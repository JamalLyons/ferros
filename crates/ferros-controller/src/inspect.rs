//! Typed inspection requests: what the worker computes for the requests that read the
//! session or edit its breakpoints and selection, and the payloads it answers with.
//!
//! Each function runs on the controller thread with the session; front ends get plain
//! data back ([`RenderedValue`], [`Evaluation`], [`NodeEvaluation`], [`StopDetails`], and
//! session and value types such as [`LogicalBreakpoint`],
//! [`StackFrame`](ferros_core::types::StackFrame) and [`ValueNode`]).

use ferros_core::backend::{StopEvent, WatchAccess};
use ferros_core::error::{DebuggerError, Result};
use ferros_core::session::{
    BreakpointHit, BreakpointLocation, ErrorPropagation, HitCondition, LogicalBreakpoint, LogicalBreakpointId,
    NoVariableInfo, Session, SourcePosition, Watchpoint, WatchpointHit,
};
use ferros_core::types::{Address, FrameOrigin, StackFrame, ThreadId};
use ferros_core::values::{
    FormatOptions, FormattedValue, Path, PathError, Query, QueryBudget, QueryOptions, QueryOutput, ValueChildren,
    ValueLocation, ValueNode, Variable, VariableKind,
};

use crate::{Notice, Response};

/// Where a [`RenderedValue`] lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueOrigin
{
    /// A formal parameter of the selected frame's function.
    Argument
    {
        /// The value's runtime address, when it lives in contiguous memory.
        address: Option<Address>,
    },
    /// A local of the selected frame.
    Local
    {
        /// The value's runtime address, when it lives in contiguous memory.
        address: Option<Address>,
    },
    /// A static of the main executable, at this runtime address when a mapped segment
    /// holds it.
    Static
    {
        /// The static's runtime address in the loaded image.
        address: Option<Address>,
        /// The static's link-time address in the image file, from the debug information.
        file_address: u64,
        /// The static's qualified name (for example `my_crate::config::LIMIT`).
        name: String,
    },
    /// A value reached by evaluating a path (field access, indexing, map lookup or
    /// dereference) from a variable or static.
    Projected
    {
        /// The evaluated value's runtime address, when it lives in contiguous memory.
        address: Option<Address>,
        /// The root static's qualified name, when the path's root is a static.
        static_name: Option<String>,
    },
}

/// A variable rendered as text on the controller thread
/// ([`Session::format_variable`] with the request's [`FormatOptions`]:
/// [`ControllerOptions::format`](super::ControllerOptions::format) unless
/// [`Request::WithFormat`](super::Request::WithFormat) overrides it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedValue
{
    /// The variable's name; a static's is its qualified name.
    pub name: String,
    /// The value's type name, when known.
    pub type_name: Option<String>,
    /// The value's text; `<unavailable: reason>` when [`unavailable`](Self::unavailable)
    /// is set.
    pub text: String,
    /// Why the value as a whole could not be read ([`FormattedValue::unavailable`]);
    /// `None` when it rendered, even with unreadable parts inside it.
    pub unavailable: Option<String>,
    /// An argument, a local, a static, or a value projected from one.
    pub origin: ValueOrigin,
    /// Lazy child-expansion handle and count, or `None` for a leaf.
    pub children: Option<ValueChildren>,
}

impl RenderedValue
{
    fn new(name: String, formatted: FormattedValue, origin: ValueOrigin, children: Option<ValueChildren>) -> Self
    {
        Self {
            name,
            type_name: formatted.type_name,
            text: formatted.text,
            unavailable: formatted.unavailable,
            origin,
            children,
        }
    }

    /// `node` as a rendered value: its summary is [`Session::format_variable`]'s text
    /// (or [`Session::format_path`]'s) with the same options, so the value is formatted
    /// and its memory read once.
    fn from_node(name: String, node: ValueNode, origin: ValueOrigin) -> Self
    {
        Self {
            name,
            type_name: node.type_name,
            text: node.summary,
            unavailable: node.unavailable,
            origin,
            children: node.children,
        }
    }

    /// `variable` rendered once through [`Session::variable_node`], or through
    /// [`Session::format_variable`] with no children when no node can be built.
    pub(super) fn variable(session: &mut Session, variable: Variable, origin: ValueOrigin, format: FormatOptions) -> Self
    {
        match session.variable_node(&variable, format) {
            Ok(node) => Self::from_node(variable.name, node, origin),
            Err(error) => {
                tracing::debug!("no value node for {}: {error}", variable.name);
                let formatted = session.format_variable(&variable, format);
                Self::new(variable.name, formatted, origin, None)
            }
        }
    }
}

impl ValueOrigin
{
    /// The origin of `variable`, an argument or local of the selected frame.
    pub(super) fn frame(variable: &Variable) -> Self
    {
        let address = match variable.value.location {
            Some(ValueLocation::Memory(address)) => Some(address),
            _ => None,
        };
        match variable.kind {
            VariableKind::Argument => Self::Argument { address },
            VariableKind::Local | VariableKind::Static => Self::Local { address },
        }
    }
}

/// The answer to [`Request::Evaluate`](super::Request::Evaluate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evaluation
{
    /// The value the path selects. [`RenderedValue::name`] is the path when it has
    /// projections (fields, indices, dereferences), or the resolved variable's name (for
    /// a static, its qualified name) when the path is a bare variable name — matching
    /// [`NodeEvaluation::Value`].
    Value(RenderedValue),
    /// No local of the selected frame and no static is named by the path's root.
    /// [`Requester::frame_notices`](super::Requester::frame_notices) says when that is
    /// because the frame's build has no variable information.
    NotFound,
    /// The root was found but the path cannot be evaluated from it.
    Invalid(PathError),
}

/// The answer to [`Request::EvaluateNode`](super::Request::EvaluateNode).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeEvaluation
{
    /// The node of the value the path selects. [`ValueNode::name`] is the path when it
    /// has projections, or the resolved variable's name (for a static, its qualified
    /// name) when the path is a bare variable name — matching [`Evaluation::Value`].
    Value(ValueNode),
    /// No local of the frame and no static is named by the path's root, as
    /// [`Evaluation::NotFound`].
    NotFound,
    /// The root was found but the path cannot be evaluated from it.
    Invalid(PathError),
}

/// What the session knows about a stop, answered by
/// [`Request::StopDetails`](super::Request::StopDetails). Every lookup is best effort.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StopDetails
{
    /// For a breakpoint stop, the logical breakpoint hit at the stop's pc.
    pub breakpoint: Option<BreakpointHit>,
    /// For a single-step, fault, panic or error stop, the stopped thread's pc, when its registers can
    /// be read.
    pub pc: Option<Address>,
    /// For a breakpoint, single-step or watchpoint stop, the function and source line of
    /// the pc: the hit site's position, or the position looked up for the pc.
    pub position: SourcePosition,
    /// For a watchpoint stop, the watchpoint and the value before and after the access.
    pub watchpoint: Option<WatchpointHit>,
    /// For a [`StopEvent::ErrorPropagated`] stop, the error with its type, or why its value is
    /// not available, and the program's frame it is from.
    pub error: Option<ErrorPropagation>,
    /// The session's stop generation when these details were read.
    pub stop_generation: Option<u64>,
    /// Warnings about this stop; empty when there is nothing to say.
    pub notices: Vec<Notice>,
}

/// Add a breakpoint and return its record.
pub(super) fn set_breakpoint(session: &mut Session, location: BreakpointLocation) -> Result<LogicalBreakpoint>
{
    set_breakpoint_with_condition(session, location, None)
}

/// Add a breakpoint with an optional hit condition and return its record.
pub(super) fn set_breakpoint_with_condition(
    session: &mut Session,
    location: BreakpointLocation,
    hit_condition: Option<HitCondition>,
) -> Result<LogicalBreakpoint>
{
    let id = session.set_breakpoint_with_condition(location, hit_condition)?;
    session
        .breakpoint(id)
        .cloned()
        .ok_or_else(|| DebuggerError::Io(std::io::Error::other("the new breakpoint disappeared")))
}

/// Update a breakpoint's hit condition and return its updated record.
pub(super) fn set_breakpoint_hit_condition(
    session: &mut Session,
    id: LogicalBreakpointId,
    condition: Option<HitCondition>,
) -> Result<LogicalBreakpoint>
{
    session.set_breakpoint_hit_condition(id, condition)?;
    session
        .breakpoint(id)
        .cloned()
        .ok_or_else(|| DebuggerError::Io(std::io::Error::other("the breakpoint disappeared")))
}

/// Add a breakpoint, software or hardware, with its hit condition, value condition and log
/// message, in one worker turn, and return its record. A failure to condition it deletes
/// it again.
pub(super) fn set_conditional_breakpoint(session: &mut Session, spec: crate::BreakpointSpec) -> Result<LogicalBreakpoint>
{
    let crate::BreakpointSpec {
        location,
        hit_condition,
        condition,
        log_message,
        log_collect,
        hardware,
    } = spec;
    let id = if hardware {
        session.set_hardware_breakpoint(location, hit_condition)?
    } else {
        session.set_breakpoint_with_condition(location, hit_condition)?
    };
    let conditioned = session
        .set_breakpoint_condition(id, condition)
        .and_then(|()| session.set_breakpoint_log_message(id, log_message))
        .and_then(|()| session.set_breakpoint_log_collect(id, log_collect));
    if let Err(error) = conditioned {
        if let Err(cleanup) = session.delete_breakpoint(id) {
            tracing::warn!("could not delete breakpoint {} after a failed edit: {cleanup}", id.raw());
        }
        return Err(error);
    }
    update_breakpoint(session, id, |_| Ok(()))
}

/// Apply `update` to breakpoint `id` and return its updated record.
pub(super) fn update_breakpoint(
    session: &mut Session,
    id: LogicalBreakpointId,
    update: impl FnOnce(&mut Session) -> Result<()>,
) -> Result<LogicalBreakpoint>
{
    update(session)?;
    session
        .breakpoint(id)
        .cloned()
        .ok_or_else(|| DebuggerError::Io(std::io::Error::other("the breakpoint disappeared")))
}

/// The selected frame's arguments and locals, rendered.
pub(super) fn locals(session: &mut Session, format: FormatOptions) -> Result<Vec<RenderedValue>>
{
    let variables = session.selected_frame_variables()?;
    Ok(variables
        .into_iter()
        .map(|variable| {
            let origin = ValueOrigin::frame(&variable);
            RenderedValue::variable(session, variable, origin, format)
        })
        .collect())
}

/// The operands on `source_line` in the selected frame, each named by its path: a value
/// that renders, or the reason it cannot as an unavailable value.
pub(super) fn operands(session: &mut Session, source_line: &str, format: FormatOptions) -> Result<Vec<RenderedValue>>
{
    let thread = session.selected_thread().ok_or(DebuggerError::NoThreadSelected)?;
    let index = session.selected_frame();
    let operands = session.source_line_operands(thread, index, source_line, format)?;
    let origin = ValueOrigin::Projected {
        address: None,
        static_name: None,
    };
    Ok(operands
        .into_iter()
        .map(|operand| {
            let name = operand.path.to_string();
            let formatted = operand.value.unwrap_or_else(|error| FormattedValue::unavailable(None, error));
            RenderedValue::new(name, formatted, origin.clone(), None)
        })
        .collect())
}

/// The main executable's statics whose name contains `filter`, rendered.
pub(super) fn globals(session: &mut Session, filter: Option<&str>, format: FormatOptions) -> Result<Vec<RenderedValue>>
{
    let statics = session.statics(filter)?;
    Ok(statics
        .into_iter()
        .map(|found| {
            let origin = ValueOrigin::Static {
                address: found.address,
                file_address: found.file_address,
                name: found.variable.name.clone(),
            };
            RenderedValue::variable(session, found.variable, origin, format)
        })
        .collect())
}

/// The local of the selected frame named `root` or, when none has that name, the static.
fn root_variable(session: &mut Session, root: &str) -> Result<Option<Variable>>
{
    let variables = session.selected_frame_variables()?;
    // Outer scopes precede inner scopes, so the last declaration wins when shadowed.
    if let Some(variable) = variables.into_iter().rfind(|variable| variable.name == root) {
        return Ok(Some(variable));
    }
    Ok(session.static_variable(root)?.map(|found| found.variable))
}

/// Why the selected frame has no variables when its build has no information about them.
pub(super) fn selected_no_variable_info(session: &mut Session) -> Option<NoVariableInfo>
{
    let thread = session.selected_thread()?;
    session.no_variable_info(thread, session.selected_frame()).ok().flatten()
}

/// The error for a `root` that names nothing in the selected frame. When the frame's build
/// has no variable information it says so: the name may well be a variable.
fn no_root(session: &mut Session, root: &str) -> DebuggerError
{
    let why = selected_no_variable_info(session).map_or_else(String::new, |missing| format!(": {missing}"));
    DebuggerError::InvalidArgument(format!("no variable or static named '{root}' in the selected frame{why}"))
}

/// Watch the value `path` selects from a local of the selected frame or a static, and
/// return the new watchpoint.
pub(super) fn set_watchpoint(session: &mut Session, path: &Path, access: WatchAccess) -> Result<Watchpoint>
{
    let Some(root) = root_variable(session, path.root())? else {
        return Err(no_root(session, path.root()));
    };
    let id = session.set_watchpoint(&root, path, access)?;
    session
        .watchpoints()
        .into_iter()
        .find(|watchpoint| watchpoint.id == id)
        .ok_or_else(|| DebuggerError::Io(std::io::Error::other("the new watchpoint disappeared")))
}

/// Evaluate `path` from a local of the selected frame or, when none has its root's name,
/// a static.
pub(super) fn evaluate(session: &mut Session, path: &Path, format: FormatOptions) -> Result<Evaluation>
{
    let root = path.root();
    let variables = session.selected_frame_variables()?;
    // Outer scopes precede inner scopes, so the last declaration wins when shadowed.
    // A local shadows a static of the same name, as in Rust.
    let (variable, origin) = if let Some(variable) = variables.into_iter().rfind(|variable| variable.name == root) {
        let origin = ValueOrigin::frame(&variable);
        (variable, origin)
    } else {
        let Some(found) = session.static_variable(root)? else {
            return Ok(Evaluation::NotFound);
        };
        let origin = ValueOrigin::Static {
            address: found.address,
            file_address: found.file_address,
            name: found.variable.name.clone(),
        };
        (found.variable, origin)
    };
    if path.is_variable() {
        return Ok(Evaluation::Value(RenderedValue::variable(session, variable, origin, format)));
    }
    let static_name = match origin {
        ValueOrigin::Static { name, .. } => Some(name),
        _ => None,
    };
    // The selected frame's variables were read, so the session is stopped and
    // `path_node` fails exactly where `format_path` would.
    Ok(match session.path_node(&variable, path, format) {
        Ok(node) => {
            let origin = ValueOrigin::Projected {
                address: node.address,
                static_name,
            };
            Evaluation::Value(RenderedValue::from_node(path.to_string(), node, origin))
        }
        Err(error) => Evaluation::Invalid(error),
    })
}

/// Run `query` over a local of the selected frame or, when none has its root's name, a
/// static, starting at source position `start` (see [`Session::query`]). Summaries use
/// `format`; the walk keeps the default budget.
pub(super) fn query(session: &mut Session, query: &Query, start: u64, format: FormatOptions) -> Result<QueryOutput>
{
    let root = query.path().root();
    let Some(variable) = root_variable(session, root)? else {
        return Err(no_root(session, root));
    };
    let options = QueryOptions {
        format,
        budget: QueryBudget::DEFAULT,
        start,
    };
    session
        .query(&variable, query, options)
        .map_err(|error| DebuggerError::InvalidArgument(error.to_string()))
}

/// Value-tree nodes for the arguments and locals of frame `index` of `thread`.
pub(super) fn frame_nodes(
    session: &mut Session,
    thread: ThreadId,
    index: usize,
    format: FormatOptions,
) -> Result<Vec<ValueNode>>
{
    let variables = session.frame_variables_for(thread, index)?;
    variables
        .iter()
        .map(|variable| session.variable_node(variable, format))
        .collect()
}

/// The total number of statics of the main executable and value-tree nodes for statics
/// `start..start + count`, named by qualified name. Only that slice is read and built.
pub(super) fn static_nodes(
    session: &mut Session,
    start: usize,
    count: usize,
    format: FormatOptions,
) -> Result<(usize, Vec<ValueNode>)>
{
    let (total, statics) = session.statics_page(start, count)?;
    let nodes = statics
        .iter()
        .map(|found| session.variable_node(&found.variable, format))
        .collect::<Result<_>>()?;
    Ok((total, nodes))
}

/// Evaluate `path` to a node from a local of frame `index` of `thread` or, when none has
/// its root's name, a static: the lookup [`evaluate`] does for the selected frame.
pub(super) fn evaluate_node(
    session: &mut Session,
    thread: ThreadId,
    index: usize,
    path: &Path,
    format: FormatOptions,
) -> Result<NodeEvaluation>
{
    let root = path.root();
    let variables = session.frame_variables_for(thread, index)?;
    let variable = if let Some(variable) = variables.into_iter().rfind(|variable| variable.name == root) {
        variable
    } else {
        let Some(found) = session.static_variable(root)? else {
            return Ok(NodeEvaluation::NotFound);
        };
        found.variable
    };
    Ok(match session.path_node(&variable, path, format) {
        Ok(node) => NodeEvaluation::Value(node),
        Err(error) => NodeEvaluation::Invalid(error),
    })
}

/// Select the frame that `event`'s reported position names ([`stop_details`]), so the
/// variables a front end shows next are those of the function its stop banner names
/// (#586). Best effort: a stop with no function, or an unwind that fails, leaves frame `0`.
pub(super) fn select_stop_frame(session: &mut Session, event: &StopEvent)
{
    // The session has selected the frame the error is from.
    if matches!(event, StopEvent::ErrorPropagated { .. }) {
        return;
    }
    if let StopEvent::Panic { thread, .. } = event {
        match session.panic_origin(*thread) {
            Ok(Some((index, _))) => {
                if let Err(error) = session.select_frame(index) {
                    tracing::debug!("no frame selected for the panic's origin: {error}");
                }
            }
            Ok(None) => {}
            Err(error) => tracing::debug!("could not find the panic's origin frame: {error}"),
        }
        return;
    }
    if let StopEvent::Interrupted { thread: Some(thread) } | StopEvent::Fault { thread, .. } = event {
        let pc = session.read_registers_for(*thread).ok().map(|registers| registers.pc);
        let (frame_index, position) = user_position(session, *thread, pc);
        if let Some(index) = frame_index {
            if let Err(error) = session.select_frame(index) {
                tracing::debug!("no frame selected for the stop's user frame: {error}");
            }
        } else if position.function.is_some()
            && let Err(error) = session.select_frame_at(&position)
        {
            tracing::debug!("no frame selected for the stop's position: {error}");
        }
        return;
    }
    let position = stop_details(session, event).0.position;
    if position.function.is_none() {
        return;
    }
    if let Err(error) = session.select_frame_at(&position) {
        tracing::debug!("no frame selected for the stop's position: {error}");
    }
}

/// Answer [`Request::ErrorChains`](super::Request::ErrorChains). Only the page is copied: a
/// chain can have dozens of variables, and the worker waits for the program meanwhile.
pub(super) fn error_chains(session: &Session, start: usize, count: usize) -> Response
{
    let chains = session.error_chains();
    Response::ErrorChains {
        total: chains.len(),
        chains: chains.iter().skip(start).take(count).cloned().collect(),
    }
}

/// What the session knows about `event`.
pub(super) fn stop_details(session: &mut Session, event: &StopEvent) -> (StopDetails, Option<Address>)
{
    // Where the code at the reported position is, when that is not the stopped pc.
    let mut frame_pc = None;
    let mut details = match event {
        StopEvent::Breakpoint { pc, .. } => {
            let breakpoint = session.breakpoint_hit().filter(|hit| hit.site.address == *pc);
            let position = match &breakpoint {
                Some(hit) => hit.site.position.clone(),
                None => session.source_position(*pc).unwrap_or_default(),
            };
            StopDetails {
                breakpoint,
                pc: None,
                position,
                ..StopDetails::default()
            }
        }
        StopEvent::Panic { thread, pc, .. } => {
            let position = match session.panic_origin(*thread) {
                Ok(Some((index, position))) => {
                    frame_pc = pc_of_frame(session, *thread, index);
                    position
                }
                _ => SourcePosition::default(),
            };
            StopDetails {
                pc: Some(*pc),
                position,
                ..StopDetails::default()
            }
        }
        StopEvent::ErrorPropagated { thread, pc, .. } => {
            let error = session
                .error_propagation()
                .filter(|_| session.last_stop() == Some(event))
                .cloned();
            let origin = error.as_ref().and_then(|error| error.origin.clone());
            if let Some((index, _)) = &origin {
                frame_pc = pc_of_frame(session, *thread, *index);
            }
            StopDetails {
                pc: Some(*pc),
                position: origin.map_or_else(SourcePosition::default, |(_, position)| position),
                error,
                ..StopDetails::default()
            }
        }
        StopEvent::SingleStep { thread } => match session.read_registers_for(*thread) {
            Ok(registers) => StopDetails {
                pc: Some(registers.pc),
                // A step into an inlined call names the inlined function (#923).
                position: match session.inline_step_position(*thread) {
                    Some(position) => position,
                    None => session.source_position(registers.pc).unwrap_or_default(),
                },
                ..StopDetails::default()
            },
            Err(_) => StopDetails::default(),
        },
        StopEvent::Watchpoint { thread, .. } => {
            let pc = session.read_registers_for(*thread).ok().map(|registers| registers.pc);
            StopDetails {
                pc,
                position: pc.and_then(|pc| session.source_position(pc).ok()).unwrap_or_default(),
                watchpoint: session.watchpoint_hit(FormatOptions::default()),
                ..StopDetails::default()
            }
        }
        StopEvent::Exec { thread, .. } => StopDetails {
            pc: session.read_registers_for(*thread).ok().map(|registers| registers.pc),
            ..StopDetails::default()
        },
        StopEvent::Interrupted { thread: Some(thread) } | StopEvent::Fault { thread, .. } => {
            let pc = session.read_registers_for(*thread).ok().map(|registers| registers.pc);
            let (frame_index, position) = user_position(session, *thread, pc);
            frame_pc = frame_index.and_then(|index| pc_of_frame(session, *thread, index));
            StopDetails {
                pc,
                position,
                ..StopDetails::default()
            }
        }
        _ => StopDetails::default(),
    };
    details.stop_generation = Some(session.stop_generation());
    let stopped_pc = match event {
        StopEvent::Breakpoint { pc, .. } => Some(*pc),
        _ => details.pc,
    };
    (details, frame_pc.or(stopped_pc))
}

/// The pc of frame `index` of `thread`.
fn pc_of_frame(session: &mut Session, thread: ThreadId, index: usize) -> Option<Address>
{
    let frames = session.stack_trace_for(thread, index + 1).ok()?;
    frames.get(index).map(|frame| frame.pc)
}

/// Best-effort source position for a thread that was interrupted or faulted: its own pc when that is user
/// code, else the innermost user frame in its stack, else its pc's position (if any),
/// else the innermost frame with a source location or symbol name. Only the frames that are
/// certain to have no gap before them count.
fn user_position(session: &mut Session, thread: ThreadId, pc: Option<Address>) -> (Option<usize>, SourcePosition)
{
    const MAX_INTERRUPT_FRAMES: usize = 64;
    let pc_position = pc
        .and_then(|pc| session.source_position(pc).ok())
        .filter(|position| *position != SourcePosition::default());
    if let Some(position) = &pc_position
        && FrameOrigin::classify(position.function.as_deref(), position.file.as_deref()) == FrameOrigin::User
    {
        return (None, position.clone());
    }

    // A frame after a gap is not the one that made the call, and its line would be wrong.
    let own = |frame: &StackFrame| frame.origin() == FrameOrigin::User;
    if let Ok(frames) = session.certain_frames(thread, MAX_INTERRUPT_FRAMES, own) {
        if let Some(frame) = frames.iter().find(|frame| own(frame)) {
            return (Some(frame.index), frame_position(frame));
        }
        if let Some(position) = pc_position {
            return (None, position);
        }
        if let Some(frame) = frames
            .iter()
            .find(|frame| frame.location.is_some())
            .or_else(|| frames.iter().find(|frame| frame.symbol.is_some()))
        {
            return (Some(frame.index), frame_position(frame));
        }
    }

    (None, pc_position.unwrap_or_default())
}

fn frame_position(frame: &StackFrame) -> SourcePosition
{
    SourcePosition {
        function: frame.symbol.as_ref().map(|symbol| symbol.display_name().to_owned()),
        file: frame.location.as_ref().map(|location| location.file.clone()),
        line: frame.location.as_ref().and_then(|location| location.line),
    }
}
