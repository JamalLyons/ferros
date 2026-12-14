//! The `watchpoint` object, and what a watchpoint stop saw.

use serde::{Deserialize, Serialize};

use crate::hex::HexAddress;

/// A hardware watchpoint (`watchpoint`), as `watch` and `watchpoints` report it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watchpoint
{
    /// Its id.
    pub id: u64,
    /// The path it watches, as given (`counter`, `point.x`).
    pub expression: String,
    /// First byte watched.
    pub address: HexAddress,
    /// Bytes watched.
    pub len: u8,
    /// Which accesses stop: `read`, `write` or `access`.
    pub access: String,
    /// The value's type name, when known.
    pub type_name: Option<String>,
    /// Accesses it has stopped on.
    pub hit_count: u64,
}

impl From<&ferros_core::Watchpoint> for Watchpoint
{
    fn from(watchpoint: &ferros_core::Watchpoint) -> Self
    {
        Self {
            id: watchpoint.id.raw(),
            expression: watchpoint.expression.clone(),
            address: HexAddress::from(watchpoint.address),
            len: watchpoint.len,
            access: watchpoint.access.as_str().to_owned(),
            type_name: watchpoint.type_name.clone(),
            hit_count: watchpoint.hit_count,
        }
    }
}

/// What a `watchpoint` stop saw (`watchpoint` of a `stop`): which watchpoint, and the
/// value before and after the access.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchpointHit
{
    /// The watchpoint's id.
    pub id: u64,
    /// The path it watches.
    pub expression: String,
    /// Its hit count, this access included.
    pub hit_count: u64,
    /// The value when the watchpoint was set or last stopped.
    pub old: String,
    /// The value after the access.
    pub new: String,
}

impl From<&ferros_core::WatchpointHit> for WatchpointHit
{
    fn from(hit: &ferros_core::WatchpointHit) -> Self
    {
        Self {
            id: hit.watchpoint.id.raw(),
            expression: hit.watchpoint.expression.clone(),
            hit_count: hit.watchpoint.hit_count,
            old: hit.old.text.clone(),
            new: hit.new.text.clone(),
        }
    }
}

/// A watchpoint was removed (`watchpoint_deleted`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchpointDeleted
{
    /// Its id.
    pub id: u64,
}

/// Every watchpoint, in id order (`watchpoints_list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchpointsList
{
    /// The watchpoints.
    pub watchpoints: Vec<Watchpoint>,
}
