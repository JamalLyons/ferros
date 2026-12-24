//! The `breakpoint` object, built from a `LogicalBreakpoint`.

use std::fmt;

use ferros_core::{DebuggerError, LogicalBreakpoint};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::hex::HexAddress;
use crate::open;

/// What a breakpoint asked for (`location`), tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BreakpointLocation
{
    /// A source line.
    Line
    {
        /// The file as given.
        file: String,
        /// 1-based line.
        line: u32,
    },
    /// A function's entry.
    Function
    {
        /// The function path as given.
        function: String,
    },
    /// An instruction address.
    Address
    {
        /// The address.
        address: HexAddress,
    },
    /// A `kind` this build does not know, as received ([`open`](crate::open)).
    #[serde(untagged)]
    Unrecognized
    {
        /// The unknown `kind`.
        #[serde(deserialize_with = "unlisted_location")]
        kind: String,
        /// The object's other fields.
        #[serde(flatten)]
        fields: Map<String, Value>,
    },
}

/// Reads the `kind` of [`BreakpointLocation::Unrecognized`].
fn unlisted_location<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error>
{
    open::unlisted(deserializer, &["line", "function", "address"])
}

impl From<&ferros_core::BreakpointLocation> for BreakpointLocation
{
    fn from(location: &ferros_core::BreakpointLocation) -> Self
    {
        match location {
            ferros_core::BreakpointLocation::Line { file, line } => Self::Line {
                file: file.clone(),
                line: *line,
            },
            ferros_core::BreakpointLocation::Function(function) => Self::Function {
                function: function.clone(),
            },
            ferros_core::BreakpointLocation::Address(address) => Self::Address {
                address: HexAddress::from(*address),
            },
        }
    }
}

/// Fails with [`DebuggerError::InvalidArgument`] for a location this build does not know.
impl TryFrom<&BreakpointLocation> for ferros_core::BreakpointLocation
{
    type Error = DebuggerError;

    fn try_from(location: &BreakpointLocation) -> Result<Self, DebuggerError>
    {
        Ok(match location {
            BreakpointLocation::Line { file, line } => Self::Line {
                file: file.clone(),
                line: *line,
            },
            BreakpointLocation::Function { function } => Self::Function(function.clone()),
            BreakpointLocation::Address { address } => Self::Address(ferros_core::Address::from(address.0)),
            BreakpointLocation::Unrecognized { kind, .. } => {
                return Err(DebuggerError::InvalidArgument(format!(
                    "unknown breakpoint location `{kind}`"
                )));
            }
        })
    }
}

/// One resolved trap of a breakpoint (`sites[]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreakpointSite
{
    /// The trap address.
    pub address: HexAddress,
    /// The function containing it, when known.
    pub function: Option<String>,
    /// Its source file, when known.
    pub file: Option<String>,
    /// Its 1-based line, when known.
    pub line: Option<u32>,
    /// The library holding it, by its loader-reported path. Absent for a site in the main
    /// executable (added after v1 shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

impl From<&ferros_core::BreakpointSite> for BreakpointSite
{
    fn from(site: &ferros_core::BreakpointSite) -> Self
    {
        Self {
            address: HexAddress::from(site.address),
            function: site.position.function.clone(),
            file: site.position.file.clone(),
            line: site.position.line,
            image: site.image.as_ref().map(|path| path.display().to_string()),
        }
    }
}

/// A hit-count condition on a breakpoint (`hit_condition`), tagged by `op`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HitCondition
{
    /// Stop only on hit `count` (`== count`).
    Equal
    {
        /// The target hit count.
        count: u64,
    },
    /// Stop on hit `count` and every hit after (`>= count`).
    GreaterOrEqual
    {
        /// The minimum hit count.
        count: u64,
    },
    /// Stop on every `count`-th hit (`% count`).
    Multiple
    {
        /// The divisor (at least 1).
        count: u64,
    },
    /// An `op` this build does not know, as received ([`open`](crate::open)).
    #[serde(untagged)]
    Unrecognized
    {
        /// The unknown `op`.
        #[serde(deserialize_with = "unlisted_hit_condition")]
        op: String,
        /// The object's other fields.
        #[serde(flatten)]
        fields: Map<String, Value>,
    },
}

/// Reads the `op` of [`HitCondition::Unrecognized`].
fn unlisted_hit_condition<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error>
{
    open::unlisted(deserializer, &["equal", "greater_or_equal", "multiple"])
}

impl From<ferros_core::HitCondition> for HitCondition
{
    fn from(condition: ferros_core::HitCondition) -> Self
    {
        match condition {
            ferros_core::HitCondition::Equal(count) => Self::Equal { count },
            ferros_core::HitCondition::GreaterOrEqual(count) => Self::GreaterOrEqual { count },
            ferros_core::HitCondition::Multiple(count) => Self::Multiple { count },
        }
    }
}

/// Fails with [`DebuggerError::InvalidArgument`] for a condition this build does not know.
impl TryFrom<&HitCondition> for ferros_core::HitCondition
{
    type Error = DebuggerError;

    fn try_from(condition: &HitCondition) -> Result<Self, DebuggerError>
    {
        Ok(match condition {
            HitCondition::Equal { count } => Self::Equal(*count),
            HitCondition::GreaterOrEqual { count } => Self::GreaterOrEqual(*count),
            HitCondition::Multiple { count } => Self::Multiple(*count),
            HitCondition::Unrecognized { op, .. } => {
                return Err(DebuggerError::InvalidArgument(format!("unknown hit condition `{op}`")));
            }
        })
    }
}

impl fmt::Display for HitCondition
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self {
            Self::Equal { count } => ferros_core::HitCondition::Equal(*count).fmt(f),
            Self::GreaterOrEqual { count } => ferros_core::HitCondition::GreaterOrEqual(*count).fmt(f),
            Self::Multiple { count } => ferros_core::HitCondition::Multiple(*count).fmt(f),
            Self::Unrecognized { op, .. } => f.write_str(op),
        }
    }
}

/// A logical breakpoint (`breakpoint`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Breakpoint
{
    /// Its 1-based id.
    pub id: u64,
    /// What was asked for.
    pub location: BreakpointLocation,
    /// Whether it is enabled.
    pub enabled: bool,
    /// Stops across its sites while enabled.
    pub hit_count: u64,
    /// When a hit stops the program; absent when every hit stops (added after v1 shipped;
    /// readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_condition: Option<HitCondition>,
    /// The value condition as written (`i == 7`); absent when there is none (added after
    /// v1 shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// A logpoint's message template (`i={i}`); absent for a breakpoint that stops (added
    /// after v1 shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_message: Option<String>,
    /// `true` when this logpoint aggregates hits into a `log_report` event on the next stop
    /// or exit; absent for plain logpoints and stopping breakpoints (added after v1 shipped;
    /// readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collect: bool,
    /// The `where` filter for sampling matching hits in a `collect` report; absent when
    /// none (added after v1 shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collect_where: Option<String>,
    /// `null` when resolved; otherwise why it is not.
    pub pending: Option<String>,
    /// Its resolved traps.
    pub sites: Vec<BreakpointSite>,
    /// `true` when its sites are hardware execution breakpoints instead of traps; absent
    /// for a software breakpoint (added after v1 shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hardware: bool,
}

impl From<&LogicalBreakpoint> for Breakpoint
{
    fn from(breakpoint: &LogicalBreakpoint) -> Self
    {
        Self {
            id: breakpoint.id.raw(),
            location: BreakpointLocation::from(&breakpoint.location),
            enabled: breakpoint.enabled,
            hit_count: breakpoint.hit_count,
            hit_condition: breakpoint.hit_condition.map(HitCondition::from),
            condition: breakpoint.condition.as_ref().map(ToString::to_string),
            log_message: breakpoint.log_message.as_ref().map(ToString::to_string),
            collect: breakpoint.log_collect.is_some(),
            collect_where: breakpoint
                .log_collect
                .as_ref()
                .and_then(|collect| collect.where_condition.as_ref().map(ToString::to_string)),
            pending: breakpoint.pending.clone(),
            sites: breakpoint.sites.iter().map(BreakpointSite::from).collect(),
            hardware: breakpoint.hardware,
        }
    }
}

impl From<LogicalBreakpoint> for Breakpoint
{
    fn from(breakpoint: LogicalBreakpoint) -> Self
    {
        Self::from(&breakpoint)
    }
}
