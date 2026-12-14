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
    BreakpointHit, BreakpointLocation, HitCondition, LogicalBreakpoint, LogicalBreakpointId, Session, SourcePosition,
    Watchpoint, WatchpointHit,
};
use ferros_core::types::{Address, ThreadId};
use ferros_core::values::{
    FormatOptions, FormattedValue, LogMessage, Path, PathError, ValueChildren, ValueCondition, ValueLocation, ValueNode,
    Variable, VariableKind,
};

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
    /// An argument, a local or a static.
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
}

impl ValueOrigin
{
    /// The origin of `variable`, an argument or local of the selected frame.
    fn frame(variable: &Variable) -> Self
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
    /// No local of the frame and no static is named by the path's root.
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
    /// For a single-step or fault stop, the stopped thread's pc, when its registers can
    /// be read.
    pub pc: Option<Address>,
    /// For a breakpoint, single-step or watchpoint stop, the function and source line of
    /// the pc: the hit site's position, or the position looked up for the pc.
    pub position: SourcePosition,
    /// For a watchpoint stop, the watchpoint and the value before and after the access.
    pub watchpoint: Option<WatchpointHit>,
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

/// Add a breakpoint with its hit condition, value condition and log message, in one
/// worker turn, and return its record. A failure to condition it deletes it again.
pub(super) fn set_conditional_breakpoint(
    session: &mut Session,
    location: BreakpointLocation,
    hit_condition: Option<HitCondition>,
    condition: Option<ValueCondition>,
    log_message: Option<LogMessage>,
) -> Result<LogicalBreakpoint>
{
    let id = session.set_breakpoint_with_condition(location, hit_condition)?;
    let conditioned = session
        .set_breakpoint_condition(id, condition)
        .and_then(|()| session.set_breakpoint_log_message(id, log_message));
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
    let rendered = session.format_variables(&variables, format);
    Ok(variables
        .into_iter()
        .zip(rendered)
        .map(|(variable, formatted)| {
            let origin = ValueOrigin::frame(&variable);
            let children = session.variable_node(&variable, format).ok().and_then(|node| node.children);
            RenderedValue::new(variable.name, formatted, origin, children)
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
            let formatted = session.format_variable(&found.variable, format);
            let children = session
                .variable_node(&found.variable, format)
                .ok()
                .and_then(|node| node.children);
            let origin = ValueOrigin::Static {
                address: found.address,
                file_address: found.file_address,
                name: found.variable.name.clone(),
            };
            RenderedValue::new(found.variable.name, formatted, origin, children)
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

/// Watch the value `path` selects from a local of the selected frame or a static, and
/// return the new watchpoint.
pub(super) fn set_watchpoint(session: &mut Session, path: &Path, access: WatchAccess) -> Result<Watchpoint>
{
    let Some(root) = root_variable(session, path.root())? else {
        return Err(DebuggerError::InvalidArgument(format!(
            "no variable or static named '{}' in the selected frame",
            path.root()
        )));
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
    let name = if path.is_variable() {
        variable.name.clone()
    } else {
        path.to_string()
    };
    Ok(match session.format_path(&variable, path, format) {
        Ok(formatted) => {
            let children = session.path_node(&variable, path, format).ok().and_then(|node| node.children);
            Evaluation::Value(RenderedValue::new(name, formatted, origin, children))
        }
        Err(error) => Evaluation::Invalid(error),
    })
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
    let position = stop_details(session, event).position;
    if position.function.is_none() {
        return;
    }
    if let Err(error) = session.select_frame_at(&position) {
        tracing::debug!("no frame selected for the stop's position: {error}");
    }
}

/// What the session knows about `event`.
pub(super) fn stop_details(session: &mut Session, event: &StopEvent) -> StopDetails
{
    match event {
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
                watchpoint: None,
            }
        }
        StopEvent::Panic { thread, pc, .. } => {
            let position = session
                .panic_origin(*thread)
                .ok()
                .flatten()
                .map_or_default(|(_, position)| position);
            StopDetails {
                breakpoint: None,
                pc: Some(*pc),
                position,
                watchpoint: None,
            }
        }
        StopEvent::SingleStep { thread } => match session.read_registers_for(*thread) {
            Ok(registers) => StopDetails {
                breakpoint: None,
                pc: Some(registers.pc),
                // A step into an inlined call names the inlined function (#923).
                position: match session.inline_step_position(*thread) {
                    Some(position) => position,
                    None => session.source_position(registers.pc).unwrap_or_default(),
                },
                watchpoint: None,
            },
            Err(_) => StopDetails::default(),
        },
        StopEvent::Watchpoint { thread, .. } => {
            let pc = session.read_registers_for(*thread).ok().map(|registers| registers.pc);
            StopDetails {
                breakpoint: None,
                pc,
                position: pc.and_then(|pc| session.source_position(pc).ok()).unwrap_or_default(),
                watchpoint: session.watchpoint_hit(FormatOptions::default()),
            }
        }
        StopEvent::Fault { thread, .. } => StopDetails {
            pc: session.read_registers_for(*thread).ok().map(|registers| registers.pc),
            ..StopDetails::default()
        },
        _ => StopDetails::default(),
    }
}
