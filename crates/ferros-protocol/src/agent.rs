//! The agent view of a `stop`: a compact record for coding agents, opt-in with
//! `view: agent` on a resume (`continue`, `next`, `step`, `finish`).
//!
//! [`Stop::into_agent_view`] turns a stop and its bundle (the `operands`, `frames`,
//! `bt_hidden` and `locals` a resume's `show` asked for) into an [`AgentStop`]; the
//! [`Stop`] then serializes as that record instead of its v1 shape. The agent view drops
//! `null` fields, the pc and the thread, names the position `at` as `file:line`, gives
//! operands as an object from path to value, types in Rust-source style (`Vec<i64>`), qualifies each value handle with its stop
//! (`"h":"7.1"` is handle 1 of stop 7), lists the locals named on the stopped line
//! first, and collapses compiler-desugared locals (`iter` of a `for` loop, `__next`)
//! into `hidden`. With `full`, rows keep their address and scope and the stop keeps its
//! pc and thread.

use std::fmt;

use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::frame::Frame;
use crate::hex::HexAddress;
use crate::payloads::HiddenFrames;
use crate::stop::{FaultKind, Stop, StopReason};
use crate::variable::{Variable, VariableScope};
use crate::watchpoint::WatchpointHit;

/// Which shape a resume's stop takes (`view`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopView
{
    /// The contract v1 `stop` object, with the bundle in v1 objects.
    #[default]
    V1,
    /// The compact [`AgentStop`].
    Agent,
}

/// How [`Stop::into_agent_view`] shortens a stop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentViewOptions
{
    /// Keep each row's address and scope, and the stop's pc and thread.
    pub full: bool,
    /// A directory source paths are shown relative to when they are inside it (the
    /// front end's working directory).
    pub base_dir: Option<String>,
}

/// One value in the agent view (`operands[]` and `locals[]` of an agent `stop`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentValue
{
    /// The variable's name, or the operand's path.
    pub name: String,
    /// The rendered value (or `<unavailable: reason>`).
    pub value: String,
    /// The type in Rust-source style, when known.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// The stop-qualified handle that expands its children (`<stop>.<handle>`), for
    /// `expand_value` and `print`; absent for a leaf.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<String>,
    /// The value's runtime address (`full` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<HexAddress>,
    /// Where it is declared (`full` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<VariableScope>,
}

/// The operands of an agent `stop`: a JSON object from each path on the stopped line to
/// its rendered value, in source order (`{"c.limits.max": "5"}`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentOperands(pub Vec<(String, String)>);

impl Serialize for AgentOperands
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>
    {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (path, value) in &self.0 {
            map.serialize_entry(path, value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for AgentOperands
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>
    {
        struct OperandsVisitor;

        impl<'de> Visitor<'de> for OperandsVisitor
        {
            type Value = AgentOperands;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
            {
                f.write_str("an object from operand paths to values")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<AgentOperands, A::Error>
            {
                let mut operands = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    operands.push(entry);
                }
                Ok(AgentOperands(operands))
            }
        }

        deserializer.deserialize_map(OperandsVisitor)
    }
}

/// One frame in the agent view (`frames[]` of an agent `stop`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentFrame
{
    /// Its index in the full stack, for `frame <index>`.
    pub index: usize,
    /// Function name, without the program's crate prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    /// `file:line`, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

/// A stop in the agent view. Every field but `reason` is omitted when empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentStop
{
    /// Why it stopped.
    pub reason: StopReason,
    /// The stopping thread (`full` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<u64>,
    /// The pc at the stop (`full` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pc: Option<HexAddress>,
    /// The logical breakpoint hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakpoint_id: Option<u64>,
    /// The signal number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// For `signal`: whether continuing suppresses its delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suppressed: Option<bool>,
    /// For `fault`: its kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault_kind: Option<FaultKind>,
    /// For `exited`: the exit status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The panic message, fault description or condition error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The function, without the program's crate prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    /// `file:line` of the stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// The source line's text, trimmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_line: Option<String>,
    /// For `watchpoint`: the watchpoint and the value before and after the access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watchpoint: Option<WatchpointHit>,
    /// The session's stop generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<u64>,
    /// The operands of the stopped source line: each path and its value, in source order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operands: Option<AgentOperands>,
    /// The program's own frames, innermost first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<AgentFrame>>,
    /// Frames left out of `frames`, by origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bt_hidden: Option<HiddenFrames>,
    /// The selected frame's arguments and locals; those named on the stopped line first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locals: Option<Vec<AgentValue>>,
    /// The names of compiler-desugared locals left out of `locals`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<Vec<String>>,
}

impl From<&AgentStop> for Stop
{
    /// The v1 fields an agent record keeps; the record itself stays in [`Stop::agent`].
    fn from(agent: &AgentStop) -> Self
    {
        let mut stop = Self::new(agent.reason);
        stop.thread_id = agent.thread_id;
        stop.pc = agent.pc;
        stop.breakpoint_id = agent.breakpoint_id;
        stop.signal = agent.signal;
        stop.suppressed = agent.suppressed;
        stop.fault_kind = agent.fault_kind;
        stop.exit_code = agent.exit_code;
        stop.detail.clone_from(&agent.detail);
        stop.source_line.clone_from(&agent.source_line);
        stop.watchpoint.clone_from(&agent.watchpoint);
        stop.stop = agent.stop;
        stop.agent = Some(Box::new(agent.clone()));
        stop
    }
}

impl Stop
{
    /// This stop in the agent view: it serializes as an [`AgentStop`] built from its
    /// fields and bundle. See the [module documentation](self).
    #[must_use]
    pub fn into_agent_view(mut self, options: &AgentViewOptions) -> Self
    {
        let prefix = self
            .location
            .as_ref()
            .and_then(|location| location.function.as_deref())
            .and_then(crate_prefix)
            .map(str::to_owned);
        let prefix = prefix.as_deref();
        let base = options.base_dir.as_deref();
        let at = self
            .location
            .as_ref()
            .and_then(|location| position(base, location.file.as_deref(), location.line));
        let function = self
            .location
            .as_ref()
            .and_then(|location| location.function.as_deref())
            .map(|function| strip_prefix(function, prefix));
        let source_line = self.source_line.as_deref().map(str::trim).map(str::to_owned);

        let bundle = self.bundle.take().map_or_default(|bundle| *bundle);
        let (locals, hidden): (Vec<&Variable>, Vec<&Variable>) = bundle
            .locals
            .as_deref()
            .unwrap_or_default()
            .iter()
            .partition(|variable| !is_desugared(variable));
        let locals = on_line_first(locals, source_line.as_deref());

        // One batch, so two shown types that would shorten alike both keep full paths.
        let names: Vec<&str> = locals
            .iter()
            .map(|variable| variable.type_name.as_deref().unwrap_or_default())
            .collect();
        let mut short = ferros_core::format_rust_type_names(&names, prefix).into_iter();
        let stop = self.stop;
        let mut row = |variable: &Variable| {
            let type_name = short.next().filter(|name| !name.is_empty());
            AgentValue {
                name: variable.name.clone(),
                value: variable.value.clone(),
                type_name,
                h: variable.children_handle.map(|handle| match stop {
                    Some(stop) => format!("{stop}.{handle}"),
                    None => handle.to_string(),
                }),
                address: if options.full { variable.address } else { None },
                scope: if options.full { variable.scope } else { None },
            }
        };
        let operands = bundle.operands.as_ref().map(|operands| {
            AgentOperands(
                operands
                    .iter()
                    .map(|operand| (operand.name.clone(), operand.value.clone()))
                    .collect(),
            )
        });
        let locals_rows = bundle.locals.as_ref().map(|_| locals.into_iter().map(&mut row).collect());
        let hidden = (!hidden.is_empty()).then(|| hidden.iter().map(|variable| variable.name.clone()).collect());
        let frames = bundle
            .frames
            .as_ref()
            .map(|frames| frames.iter().map(|frame| agent_frame(frame, prefix, base)).collect());

        let agent = AgentStop {
            reason: self.reason,
            thread_id: if options.full { self.thread_id } else { None },
            pc: if options.full { self.pc } else { None },
            breakpoint_id: self.breakpoint_id,
            signal: self.signal,
            suppressed: self.suppressed,
            fault_kind: self.fault_kind,
            exit_code: self.exit_code,
            detail: self.detail.clone(),
            function,
            at,
            source_line: source_line.filter(|line| !line.is_empty()),
            watchpoint: self.watchpoint.clone(),
            stop,
            operands,
            frames,
            bt_hidden: bundle.bt_hidden,
            locals: locals_rows,
            hidden,
        };
        self.agent = Some(Box::new(agent));
        self
    }
}

/// `frame` in the agent view.
fn agent_frame(frame: &Frame, prefix: Option<&str>, base: Option<&str>) -> AgentFrame
{
    AgentFrame {
        index: frame.index,
        function: frame.function.as_deref().map(|function| strip_prefix(function, prefix)),
        at: frame
            .location
            .as_ref()
            .and_then(|location| position(base, Some(&location.file), location.line)),
    }
}

/// The crate a function belongs to: the first path segment of a qualified name.
fn crate_prefix(function: &str) -> Option<&str>
{
    let (first, _) = function.split_once("::")?;
    (!first.is_empty() && first.chars().all(|c| c.is_alphanumeric() || c == '_')).then_some(first)
}

/// `function` without `prefix::`.
fn strip_prefix(function: &str, prefix: Option<&str>) -> String
{
    prefix
        .and_then(|prefix| function.strip_prefix(prefix))
        .and_then(|rest| rest.strip_prefix("::"))
        .unwrap_or(function)
        .to_owned()
}

/// `file:line`, the file relative to `base` when inside it; `None` without a file.
pub(crate) fn position(base: Option<&str>, file: Option<&str>, line: Option<u32>) -> Option<String>
{
    let file = file?;
    let relative = base
        .map(|base| base.trim_end_matches('/'))
        .filter(|base| !base.is_empty())
        .and_then(|base| file.strip_prefix(base))
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(file);
    Some(match line {
        Some(line) => format!("{relative}:{line}"),
        None => relative.to_owned(),
    })
}

/// Whether `variable` is a local the compiler introduced for desugared syntax: a name
/// starting with `__` (`__next`, `__awaitee`), or the `iter` a `for` loop drives.
fn is_desugared(variable: &Variable) -> bool
{
    if variable.name.starts_with("__") {
        return true;
    }
    variable.name == "iter"
        && variable
            .type_name
            .as_deref()
            .is_some_and(|name| name.contains("::iter::") || name.starts_with("core::ops::range::"))
}

/// `locals` with those named on `line` first, each group in its original order.
fn on_line_first<'a>(locals: Vec<&'a Variable>, line: Option<&str>) -> Vec<&'a Variable>
{
    let Some(line) = line else { return locals };
    let words: Vec<&str> = line
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty())
        .collect();
    let (named, rest): (Vec<_>, Vec<_>) = locals
        .into_iter()
        .partition(|variable| words.contains(&variable.name.as_str()));
    named.into_iter().chain(rest).collect()
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::stop::SourcePosition;

    fn variable(name: &str, type_name: &str, value: &str, handle: Option<u64>) -> Variable
    {
        Variable {
            name: name.to_owned(),
            type_name: Some(type_name.to_owned()),
            value: value.to_owned(),
            available: true,
            unavailable_reason: None,
            address: Some(HexAddress(0x1000)),
            scope: Some(VariableScope::Local),
            children_handle: handle,
            has_children: handle.is_some(),
        }
    }

    fn stop() -> Stop
    {
        let mut stop = Stop::new(StopReason::Breakpoint);
        stop.thread_id = Some(7);
        stop.pc = Some(HexAddress(0x1_0000));
        stop.breakpoint_id = Some(1);
        stop.location = Some(SourcePosition {
            function: Some("demo::scenarios::run".to_owned()),
            file: Some("/work/demo/src/main.rs".to_owned()),
            line: Some(12),
        });
        stop.source_line = Some("    total += value; // here".to_owned());
        stop.stop = Some(3);
        stop.bundle = Some(Box::new(crate::stop::StopBundle {
            locals: Some(vec![
                variable("items", "alloc::vec::Vec<i64, alloc::alloc::Global>", "[1, 2]", Some(1)),
                variable(
                    "iter",
                    "core::iter::adapters::enumerate::Enumerate<core::slice::iter::Iter<i64>>",
                    "..",
                    Some(2),
                ),
                variable("value", "i64", "2", None),
                variable("total", "i64", "3", None),
            ]),
            ..Default::default()
        }));
        stop
    }

    #[test]
    fn agent_view_is_compact_and_orders_line_locals_first()
    {
        let options = AgentViewOptions {
            full: false,
            base_dir: Some("/work/demo".to_owned()),
        };
        let stop = stop().into_agent_view(&options);
        let json = serde_json::to_string(&stop).unwrap();
        assert_eq!(
            json,
            r#"{"reason":"breakpoint","breakpoint_id":1,"function":"scenarios::run","at":"src/main.rs:12","source_line":"total += value; // here","stop":3,"locals":[{"name":"value","value":"2","type":"i64"},{"name":"total","value":"3","type":"i64"},{"name":"items","value":"[1, 2]","type":"Vec<i64>","h":"3.1"}],"hidden":["iter"]}"#
        );
        let back: Stop = serde_json::from_str(&json).unwrap();
        assert_eq!(back.agent, stop.agent);
        assert_eq!(back.breakpoint_id, Some(1));
    }

    #[test]
    fn full_agent_view_keeps_addresses_scope_pc_and_thread()
    {
        let options = AgentViewOptions {
            full: true,
            base_dir: None,
        };
        let stop = stop().into_agent_view(&options);
        let agent = stop.agent.as_deref().unwrap();
        assert_eq!(agent.thread_id, Some(7));
        assert_eq!(agent.at.as_deref(), Some("/work/demo/src/main.rs:12"));
        let first = &agent.locals.as_deref().unwrap()[0];
        assert_eq!(first.address, Some(HexAddress(0x1000)));
        assert_eq!(first.scope, Some(VariableScope::Local));
    }

    #[test]
    fn v1_stop_without_bundle_serializes_as_before()
    {
        let json = serde_json::to_string(&Stop::new(StopReason::Interrupted)).unwrap();
        assert_eq!(
            json,
            r#"{"reason":"interrupted","terminal":false,"thread_id":null,"pc":null,"breakpoint_id":null,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":null,"location":null,"source_line":null}"#
        );
        let back: Stop = serde_json::from_str(&json).unwrap();
        assert_eq!(back, Stop::new(StopReason::Interrupted));
    }
}
