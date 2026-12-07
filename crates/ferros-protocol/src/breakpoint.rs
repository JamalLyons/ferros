//! The `breakpoint` object, built from a `LogicalBreakpoint`.

use ferros_core::LogicalBreakpoint;
use serde::{Deserialize, Serialize};

use crate::hex::HexAddress;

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

impl From<&BreakpointLocation> for ferros_core::BreakpointLocation
{
    fn from(location: &BreakpointLocation) -> Self
    {
        match location {
            BreakpointLocation::Line { file, line } => Self::Line {
                file: file.clone(),
                line: *line,
            },
            BreakpointLocation::Function { function } => Self::Function(function.clone()),
            BreakpointLocation::Address { address } => Self::Address(ferros_core::Address::from(address.0)),
        }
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
    /// `null` when resolved; otherwise why it is not.
    pub pending: Option<String>,
    /// Its resolved traps.
    pub sites: Vec<BreakpointSite>,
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
            pending: breakpoint.pending.clone(),
            sites: breakpoint.sites.iter().map(BreakpointSite::from).collect(),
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
