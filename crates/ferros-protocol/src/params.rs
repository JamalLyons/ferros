//! Structured request arguments: the typed `args` objects (JSON lines) and `params`
//! objects (JSON-RPC) that commands accept in place of their CLI argument string.
//!
//! Every command still takes the CLI string (`"args": "main.rs:10"`, or
//! `{"args": "main.rs:10"}`). The commands below also take an object of named fields,
//! decoded with [`decode`]. A field not listed for the command, a field of the wrong type,
//! or a missing required field is `invalid_argument`; any other command given an object
//! other than `{}` or `{"args": "..."}` is `invalid_argument` too.
//!
//! | Command (aliases) | Object | Type |
//! |---|---|---|
//! | `break` (`b`) | `{"file", "line"}`, `{"function"}` or `{"address"}`, plus optional `hit_condition`, `condition`, `log_message` | [`BreakParams`] |
//! | `delete` (`d`), `enable`, `disable` | `{"id"}` | [`BreakpointIdParams`] |
//! | `memory` (`x`) | `{"address", "length"?}` | [`MemoryParams`] |
//! | `disassemble` (`dis`) | `{"address"?}` or `{"function"?}`, plus optional `count` | [`DisassembleParams`] |
//! | `backtrace` (`bt`) | `{"limit"?, "origin"?}` | [`BacktraceParams`] |
//! | `async_backtrace` | `{"task_id"}` (or `{"id"}`) | [`AsyncBacktraceParams`] |
//! | `print` | `{"path"}` (or `{"expression"}`) | [`PrintParams`] |
//! | `expand_value` | `{"handle", "start"?, "count"?, "stop"?}` | [`ExpandValueParams`] |
//! | `query` | `{"query", "start"?}` | [`QueryParams`] |
//! | `pin` | `{"path"}` (or `{"expression"}`) | [`PinParams`] |
//! | `unpin` | `{"id"}` or `{"path"}` | [`UnpinParams`] |
//! | `continue` (`c`), `next` (`n`), `step` (`s`), `finish` (`fin`) | `{"show"?, "view"?, "full"?, "delta"?, "base"?}` | [`ResumeParams`] |
//!
//! An address ([`AddressParam`]) is a JSON unsigned integer or a string in the CLI's number
//! syntax (`"0x1000"`, `"4096"`, `_` separators allowed).
//!
//! ```
//! use ferros_protocol::params::{BreakParams, MemoryParams, decode};
//!
//! let object = serde_json::json!({"file": "src/main.rs", "line": 42});
//! let args: BreakParams = decode(object.as_object().unwrap()).unwrap();
//! assert_eq!(args.line, Some(42));
//!
//! let object = serde_json::json!({"address": "0x1000", "length": 16});
//! let memory: MemoryParams = decode(object.as_object().unwrap()).unwrap();
//! assert_eq!((memory.address.0, memory.length), (0x1000, Some(16)));
//!
//! let object = serde_json::json!({"adress": "0x1000"});
//! assert!(decode::<MemoryParams>(object.as_object().unwrap()).is_err());
//! ```

use std::fmt;

use serde::de::{self, DeserializeOwned, Unexpected, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::breakpoint::{BreakpointLocation, HitCondition};
use crate::frame::FrameOrigin;
use crate::hex::HexAddress;

/// Decode a structured arguments object into the command's parameter type.
///
/// # Errors
///
/// serde's message for an unknown field, a field of the wrong type, or a missing required
/// field (`unknown field "fle", expected one of ...`).
pub fn decode<T: DeserializeOwned>(object: &Map<String, Value>) -> Result<T, String>
{
    T::deserialize(Value::Object(object.clone())).map_err(|error| error.to_string())
}

/// Read a request's `hit_condition`. [`HitCondition`] accepts an `op` it does not know, for
/// responses; a request refuses one.
fn strict_hit_condition<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<HitCondition>, D::Error>
{
    #[derive(Deserialize)]
    #[serde(tag = "op", rename_all = "snake_case", expecting = "internally tagged enum HitCondition")]
    enum Known
    {
        Equal
        {
            count: u64
        },
        GreaterOrEqual
        {
            count: u64
        },
        Multiple
        {
            count: u64
        },
    }
    Ok(Option::<Known>::deserialize(deserializer)?.map(|known| match known {
        Known::Equal { count } => HitCondition::Equal { count },
        Known::GreaterOrEqual { count } => HitCondition::GreaterOrEqual { count },
        Known::Multiple { count } => HitCondition::Multiple { count },
    }))
}

/// Read a request's `origin`. [`FrameOrigin`] accepts a value it does not know, for
/// responses; a request refuses one.
fn strict_origin<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<FrameOrigin>, D::Error>
{
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case", expecting = "enum FrameOrigin")]
    enum Known
    {
        User,
        Std,
        Dependency,
        Unknown,
    }
    Ok(Option::<Known>::deserialize(deserializer)?.map(|known| match known {
        Known::User => FrameOrigin::User,
        Known::Std => FrameOrigin::Std,
        Known::Dependency => FrameOrigin::Dependency,
        Known::Unknown => FrameOrigin::Unknown,
    }))
}

/// A target address in a structured argument: a JSON unsigned integer, or a string
/// holding `0x`-prefixed hex or decimal (`_` separators allowed). Serialized as `"0x..."`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AddressParam(pub u64);

impl From<AddressParam> for ferros_core::Address
{
    fn from(address: AddressParam) -> Self
    {
        Self::from(address.0)
    }
}

impl Serialize for AddressParam
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>
    {
        HexAddress(self.0).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AddressParam
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>
    {
        struct AddressVisitor;

        impl Visitor<'_> for AddressVisitor
        {
            type Value = AddressParam;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
            {
                f.write_str("an unsigned integer or a \"0x...\" or decimal address string")
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<AddressParam, E>
            {
                Ok(AddressParam(value))
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<AddressParam, E>
            {
                let cleaned = text.trim().replace('_', "");
                let parsed = match cleaned.strip_prefix("0x").or_else(|| cleaned.strip_prefix("0X")) {
                    Some(hex) => u64::from_str_radix(hex, 16),
                    None => cleaned.parse::<u64>(),
                };
                parsed
                    .map(AddressParam)
                    .map_err(|_| E::invalid_value(Unexpected::Str(text), &self))
            }
        }

        deserializer.deserialize_any(AddressVisitor)
    }
}

/// `break` arguments: exactly one location (`file` with `line`, `function`, or
/// `address`), and the clauses the CLI's `hits`, `if` and `log` set.
///
/// ```json
/// {"file": "src/main.rs", "line": 42}
/// {"function": "my_crate::parse", "hit_condition": {"op": "multiple", "count": 3}}
/// {"address": "0x100003f40", "condition": "i == 7"}
/// {"file": "main.rs", "line": 12, "log_message": "i={i}"}
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BreakParams
{
    /// A source file (full path or its last components), with `line`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The 1-based line in `file`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// A Rust function path (`parse`, `my_crate::parse`, `Counter::bump`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    /// A runtime instruction address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<AddressParam>,
    /// When a hit stops (`{"op": "equal" | "greater_or_equal" | "multiple", "count": n}`).
    #[serde(default, deserialize_with = "strict_hit_condition", skip_serializing_if = "Option::is_none")]
    pub hit_condition: Option<HitCondition>,
    /// A value condition, `<path> <op> <literal>` (`i == 7`), as after the CLI's `if`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// A logpoint message template (`i={i}`), taken as written: no quoting or escapes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_message: Option<String>,
    /// `true` to aggregate logpoint hits into one `log_report` event on the next stop or
    /// exit instead of streaming a `log` event per hit. Requires `log_message`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collect: bool,
    /// Optional value condition (`<path> <op> <literal>`) for recording matching hit
    /// samples in a `collect` report (also accepted as `"where"`). Implies `collect`.
    #[serde(default, alias = "where", skip_serializing_if = "Option::is_none")]
    pub collect_where: Option<String>,
    /// `true` for a hardware execution breakpoint (the CLI's `break --hw`): no trap is
    /// written into target memory, and each site takes one of the CPU's few breakpoint
    /// slots.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hardware: bool,
}

impl BreakParams
{
    /// The one location these arguments name.
    ///
    /// # Errors
    ///
    /// A message when no location is given, more than one is, or `file` and `line` are
    /// not given together.
    pub fn location(&self) -> Result<BreakpointLocation, String>
    {
        match (&self.file, self.line, &self.function, self.address) {
            (Some(file), Some(line), None, None) => Ok(BreakpointLocation::Line {
                file: file.clone(),
                line,
            }),
            (None, None, Some(function), None) => Ok(BreakpointLocation::Function {
                function: function.clone(),
            }),
            (None, None, None, Some(address)) => Ok(BreakpointLocation::Address {
                address: HexAddress(address.0),
            }),
            (Some(_), None, None, None) => Err("\"file\" needs \"line\"".to_owned()),
            (None, Some(_), None, None) => Err("\"line\" needs \"file\"".to_owned()),
            (None, None, None, None) => {
                Err("break needs a location: {\"file\", \"line\"}, {\"function\"} or {\"address\"}".to_owned())
            }
            _ => Err("break takes one location: {\"file\", \"line\"}, {\"function\"} or {\"address\"}".to_owned()),
        }
    }
}

/// `delete`, `enable` and `disable` arguments: one breakpoint id.
///
/// ```json
/// {"id": 2}
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BreakpointIdParams
{
    /// The breakpoint's id, as `break` and `breakpoints` report it.
    pub id: u64,
}

/// `watch` arguments: the path to watch and, optionally, which accesses stop (`read`,
/// `write`, the default, or `access`).
///
/// ```json
/// {"path": "counter", "access": "write"}
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchParams
{
    /// The path; `expression` is accepted as another name for it.
    #[serde(alias = "expression")]
    pub path: String,
    /// `read`, `write` or `access`; `write` when absent.
    #[serde(default)]
    pub access: Option<String>,
}

/// `unwatch` arguments: the watchpoint to delete.
///
/// ```json
/// {"id": 1}
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchpointIdParams
{
    /// The watchpoint's id, as `watch` and `watchpoints` report it.
    pub id: u64,
}

/// `memory` arguments: where to read and how many bytes.
///
/// ```json
/// {"address": "0x16fdfe2a0", "length": 32}
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryParams
{
    /// The first byte's address.
    pub address: AddressParam,
    /// Bytes to read, 1 to 1 MiB; 64 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
}

/// `disassemble` arguments: where to start, at most one of `address` and `function`
/// (the selected frame's pc when neither is given), and how many instructions.
///
/// ```json
/// {"function": "my_crate::parse", "count": 32}
/// {"address": "0x100003f40"}
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisassembleParams
{
    /// The first instruction's address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<AddressParam>,
    /// A function to disassemble from its entry, by name or path as `break` takes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    /// Instructions to decode, 1 to 4096; 16 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
}

/// `backtrace` arguments.
///
/// ```json
/// {"limit": 8, "origin": "user"}
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BacktraceParams
{
    /// Most frames to read, at least 1; 256 when absent. With `origin`, frames read and
    /// then filtered, so fewer may be returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// Return only frames of this origin (`bt --user` is `"user"`); the others are
    /// counted per origin in the reply's `hidden`. Every frame when absent.
    #[serde(default, deserialize_with = "strict_origin", skip_serializing_if = "Option::is_none")]
    pub origin: Option<FrameOrigin>,
}

/// `print` arguments: a value path in `print`'s grammar (`v`, `point.x`, `v[2]`, `*p`).
///
/// ```json
/// {"path": "inventory.items[0]"}
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrintParams
{
    /// The path; `expression` is accepted as another name for it.
    #[serde(alias = "expression")]
    pub path: String,
}

/// `query` arguments: a query in `query`'s grammar (`results | where is Err`) and the
/// source position to resume a budget-stopped walk at.
///
/// ```json
/// {"query": "m | where is Err"}
/// {"query": "m | where is Err", "start": 2990}
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryParams
{
    /// The query: a `print` path, then `|` stages (see `query`'s help).
    pub query: String,
    /// The source position to start the walk at: a `cursor` from an earlier partial
    /// result; 0 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<u64>,
}

/// `expand_value` arguments: a `children_handle` and the page of children to return.
///
/// ```json
/// {"handle": 4, "start": 2, "count": 2}
/// {"handle": 4, "stop": 3}
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpandValueParams
{
    /// The `children_handle` from `locals`, `globals`, `print` or `expand_value`, or an
    /// agent view's stop-qualified `h` (`"7.1"`).
    pub handle: HandleParam,
    /// The first child; 0 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<u64>,
    /// Children to return; 16 when absent, at most 4096.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    /// The stop generation the handle came from; when given and different from the
    /// session's current stop, the request fails with `stale_handle`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<u64>,
}

/// A value handle in a structured argument: a JSON unsigned integer (`4`), or a string
/// holding one (`"4"`) or a stop-qualified handle from the agent view (`"7.1"`: handle 1
/// of stop 7). Serialized as an integer, or as `"<stop>.<handle>"` when qualified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HandleParam
{
    /// The stop the handle belongs to, when qualified.
    pub stop: Option<u64>,
    /// The handle.
    pub handle: u64,
}

impl HandleParam
{
    /// Parse `4`, `#4`, `7.1` or `#7.1`; `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self>
    {
        let text = text.trim();
        let text = text.strip_prefix('#').unwrap_or(text);
        let number = |part: &str| {
            (!part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| part.parse::<u64>().ok())
                .flatten()
        };
        match text.split_once('.') {
            Some((stop, handle)) => Some(Self {
                stop: Some(number(stop)?),
                handle: number(handle)?,
            }),
            None => Some(Self {
                stop: None,
                handle: number(text)?,
            }),
        }
    }
}

impl From<u64> for HandleParam
{
    fn from(handle: u64) -> Self
    {
        Self { stop: None, handle }
    }
}

impl fmt::Display for HandleParam
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self.stop {
            Some(stop) => write!(f, "{stop}.{}", self.handle),
            None => write!(f, "{}", self.handle),
        }
    }
}

impl Serialize for HandleParam
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>
    {
        match self.stop {
            Some(_) => serializer.collect_str(self),
            None => serializer.serialize_u64(self.handle),
        }
    }
}

impl<'de> Deserialize<'de> for HandleParam
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>
    {
        struct HandleVisitor;

        impl Visitor<'_> for HandleVisitor
        {
            type Value = HandleParam;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
            {
                f.write_str("a handle: an unsigned integer, or a string such as \"4\" or \"7.1\"")
            }

            fn visit_u64<E: de::Error>(self, handle: u64) -> Result<HandleParam, E>
            {
                Ok(HandleParam::from(handle))
            }

            fn visit_i64<E: de::Error>(self, handle: i64) -> Result<HandleParam, E>
            {
                u64::try_from(handle)
                    .map(HandleParam::from)
                    .map_err(|_| E::invalid_value(Unexpected::Signed(handle), &self))
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<HandleParam, E>
            {
                HandleParam::parse(text).ok_or_else(|| E::invalid_value(Unexpected::Str(text), &self))
            }
        }

        deserializer.deserialize_any(HandleVisitor)
    }
}

/// What a resume's stop brings along (`show`): the source line's operands, the selected
/// frame's locals, and at most `bt` of the program's own frames.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Show
{
    /// `operands`: the stopped line's operands.
    pub operands: bool,
    /// `locals`: the selected frame's arguments and locals.
    pub locals: bool,
    /// `bt` or `bt:<n>`: at most this many user frames (`bt` alone is 8).
    pub bt: Option<usize>,
}

impl Show
{
    /// Frames `bt` without a count shows.
    pub const DEFAULT_FRAMES: usize = 8;

    /// Whether nothing is asked for.
    #[must_use]
    pub fn is_empty(&self) -> bool
    {
        *self == Self::default()
    }

    /// Add one item: `operands`, `locals`, `bt` or `bt:<n>` (n at least 1).
    ///
    /// # Errors
    ///
    /// A message naming the item that is none of those.
    pub fn add(&mut self, item: &str) -> Result<(), String>
    {
        match item.trim() {
            "operands" => self.operands = true,
            "locals" => self.locals = true,
            "bt" => self.bt = Some(Self::DEFAULT_FRAMES),
            other => {
                let count = other
                    .strip_prefix("bt:")
                    .and_then(|count| count.parse::<usize>().ok())
                    .filter(|&count| count > 0)
                    .ok_or_else(|| {
                        format!("unknown show item '{other}' (use operands, locals, bt or bt:<n> with n at least 1)")
                    })?;
                self.bt = Some(count);
            }
        }
        Ok(())
    }

    /// Parse a comma-separated list such as `operands,locals,bt:4`.
    ///
    /// # Errors
    ///
    /// As for [`add`](Self::add).
    pub fn parse(list: &str) -> Result<Self, String>
    {
        let mut show = Self::default();
        for item in list.split(',').filter(|item| !item.trim().is_empty()) {
            show.add(item)?;
        }
        Ok(show)
    }
}

/// `pin` arguments: a value path to report on every stop.
///
/// ```json
/// {"path": "acc"}
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinParams
{
    /// The path; `expression` is accepted as another name for it.
    #[serde(alias = "expression")]
    pub path: String,
}

/// `unpin` arguments: a pin id or path to remove.
///
/// ```json
/// {"id": 1}
/// {"path": "acc"}
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnpinParams
{
    /// The pin's id, as `pin` and `pins` report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// The pinned path (`expression` is accepted as another name for it).
    #[serde(default, alias = "expression", skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Resume arguments (`continue`, `next`, `step`, `finish`): what the stop brings along and
/// in which view.
///
/// ```json
/// {"show": ["operands", "locals", "bt:4"], "view": "agent"}
/// {"delta": true, "view": "agent"}
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResumeParams
{
    /// Items for [`Show`]: `operands`, `locals`, `bt`, `bt:<n>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<Vec<String>>,
    /// The stop's shape; `v1` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<crate::agent::StopView>,
    /// In the agent view, keep addresses, scopes, the pc and the thread; with `delta`,
    /// force full locals (`explicit_full`) and refresh the cached snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full: Option<bool>,
    /// Report only what changed since the cached base stop for this frame (`--delta`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<bool>,
    /// Expected base stop generation for a delta (`--base <n>`); a mismatch falls back
    /// to full locals with `delta_fallback: "base_mismatch"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<u64>,
}

/// `tasks` arguments: `chains` groups the tasks by identical await chain
/// (`async_task_chains`); without it, `async_tasks_list`.
///
/// ```json
/// {"chains": true}
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TasksParams
{
    /// Group by await chain.
    #[serde(default)]
    pub chains: bool,
}

/// `async_backtrace` arguments: the async task id whose logical call chain to read.
///
/// ```json
/// {"task_id": 1}
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsyncBacktraceParams
{
    /// The task's id, as `tasks` reports it; `id` is accepted as another name for it.
    #[serde(alias = "id")]
    pub task_id: u64,
}
