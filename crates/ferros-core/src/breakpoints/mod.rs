//! Software breakpoint bookkeeping.
//!
//! [`Session`](crate::session::Session) owns this store. It records ids, original
//! bytes, and hit counts for software traps the session writes with
//! [`Backend::write_memory`](crate::backend::Backend::write_memory). A backend keeps
//! no breakpoint table. Hardware breakpoints and watchpoints are not modelled here
//! until `Session` can install them.
//!
//! The store is not thread-safe. Its methods take `&mut self`, and the session
//! uses it on the one thread that owns the backend.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::time::SystemTime;

use crate::types::Address;

/// Unique identifier for a breakpoint managed by the debugger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BreakpointId(u64);

impl BreakpointId
{
    /// Create a new identifier from a raw value.
    #[must_use]
    pub const fn new(raw: u64) -> Self
    {
        Self(raw)
    }

    /// Get the raw numeric representation (useful for logging / errors).
    #[must_use]
    pub const fn raw(self) -> u64
    {
        self.0
    }
}

impl fmt::Display for BreakpointId
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{}", self.0)
    }
}

impl From<u64> for BreakpointId
{
    fn from(raw: u64) -> Self
    {
        Self::new(raw)
    }
}

impl From<BreakpointId> for u64
{
    fn from(id: BreakpointId) -> Self
    {
        id.raw()
    }
}

/// Kind of a tracked breakpoint.
///
/// Only software traps exist today; the enum is non-exhaustive so hardware
/// breakpoints and watchpoints can be added when `Session` installs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BreakpointKind
{
    /// Software breakpoint implemented via trap instructions (BRK/INT3).
    Software,
}

/// Lifecycle states for a breakpoint entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakpointState
{
    /// Requested but not yet installed.
    Requested,
    /// Installed and will trigger when hit.
    Resolved,
    /// Temporarily disabled (trap removed).
    Disabled,
}

/// Public information about a breakpoint.
#[derive(Debug, Clone)]
pub struct BreakpointInfo
{
    /// Unique identifier for this breakpoint.
    pub id: BreakpointId,
    /// The memory address where the breakpoint is placed.
    pub address: Address,
    /// The kind of breakpoint.
    pub kind: BreakpointKind,
    /// Current lifecycle state of the breakpoint.
    pub state: BreakpointState,
    /// Whether the breakpoint is currently enabled and will trigger.
    pub enabled: bool,
    /// Number of times this breakpoint has been hit.
    pub hit_count: u64,
    /// Timestamp when the breakpoint was first requested.
    pub requested_at: SystemTime,
    /// Timestamp when the breakpoint was successfully installed, if resolved.
    pub resolved_at: Option<SystemTime>,
}

impl BreakpointInfo
{
    /// Create a new breakpoint info with the given identifier, address, and kind.
    /// The breakpoint starts in `Requested` state, disabled, with zero hit count.
    #[must_use]
    pub fn new(id: BreakpointId, address: Address, kind: BreakpointKind) -> Self
    {
        Self {
            id,
            address,
            kind,
            state: BreakpointState::Requested,
            enabled: false,
            hit_count: 0,
            requested_at: SystemTime::now(),
            resolved_at: None,
        }
    }
}

/// Internal payload used by the backend to restore state.
#[derive(Debug, Clone)]
pub(crate) enum BreakpointPayload
{
    /// Payload for software breakpoints.
    Software
    {
        /// Original instruction bytes that were replaced by the trap instruction.
        original_bytes: Vec<u8>,
    },
}

/// Breakpoint entry tracked by the manager.
#[derive(Debug, Clone)]
pub(crate) struct BreakpointEntry
{
    /// Public information about the breakpoint.
    pub info: BreakpointInfo,
    /// Internal payload used by the backend to restore state.
    pub payload: BreakpointPayload,
}

/// Serializable snapshot used when draining the store.
pub(crate) type BreakpointRecord = BreakpointEntry;

/// Address-keyed breakpoint table owned by one session.
///
/// Not thread-safe: every method takes `&mut self`, and the map is not wrapped
/// in a lock. Callers that share it across threads must add their own lock.
#[derive(Debug, Default)]
pub(crate) struct BreakpointStore
{
    next_id: u64,
    by_id: HashMap<BreakpointId, BreakpointEntry>,
    /// By address, so the breakpoints near one are found without a look at the rest: the
    /// session can have thousands of traps of its own. An address has one breakpoint.
    by_address: BTreeMap<Address, BreakpointId>,
}

/// More bytes than any trap instruction has.
const MAX_TRAP_LEN: u64 = 16;

impl BreakpointStore
{
    /// Create a new empty breakpoint store.
    #[must_use]
    pub fn new() -> Self
    {
        Self::default()
    }

    fn allocate_id(&mut self) -> BreakpointId
    {
        self.next_id = self.next_id.wrapping_add(1);
        BreakpointId::new(self.next_id)
    }

    /// Insert a new breakpoint entry and return the identifier that should be used
    /// by the backend for future lookups. If the provided entry already contains an
    /// id (non-zero), it is preserved; otherwise a fresh id is allocated.
    pub fn insert(&mut self, mut entry: BreakpointEntry) -> BreakpointId
    {
        let id = if entry.info.id.raw() == 0 {
            let allocated = self.allocate_id();
            entry.info.id = allocated;
            allocated
        } else {
            entry.info.id
        };
        self.by_address.insert(entry.info.address, id);
        self.by_id.insert(id, entry);
        id
    }

    /// Retrieve an immutable reference to a breakpoint entry by id.
    pub fn get(&self, id: BreakpointId) -> Option<&BreakpointEntry>
    {
        self.by_id.get(&id)
    }

    /// Retrieve a mutable reference to a breakpoint entry by id.
    pub fn get_mut(&mut self, id: BreakpointId) -> Option<&mut BreakpointEntry>
    {
        self.by_id.get_mut(&id)
    }

    /// Return the identifier that matches a given address and kind combination, if
    /// one exists.
    pub fn id_for_kind(&self, address: Address, kind: BreakpointKind) -> Option<BreakpointId>
    {
        let id = *self.by_address.get(&address)?;
        self.by_id.get(&id).filter(|entry| entry.info.kind == kind).map(|_| id)
    }

    /// Remove a breakpoint from the store, returning the entry if it was present.
    pub fn remove(&mut self, id: BreakpointId) -> Option<BreakpointEntry>
    {
        if let Some(entry) = self.by_id.remove(&id) {
            self.by_address.remove(&entry.info.address);
            Some(entry)
        } else {
            None
        }
    }

    /// List all breakpoint infos currently tracked by the store. Each info value
    /// represents the public state for the corresponding entry.
    pub fn list(&self) -> Vec<BreakpointInfo>
    {
        self.by_id.values().map(|entry| entry.info.clone()).collect()
    }

    /// Every entry whose trap instruction can overlap `len` bytes at `address`, by address.
    pub fn near(&self, address: Address, len: usize) -> impl Iterator<Item = &BreakpointEntry>
    {
        let first = Address::new(address.value().saturating_sub(MAX_TRAP_LEN - 1));
        let last = Address::new(address.value().saturating_add(len as u64));
        self.by_address.range(first..=last).filter_map(|(_, id)| self.by_id.get(id))
    }

    /// Whether any breakpoint is enabled.
    pub fn any_enabled(&self) -> bool
    {
        self.by_id.values().any(|entry| entry.info.enabled)
    }

    /// Replace the trap bytes in `data`, read at `address`, with the original bytes that the
    /// enabled breakpoints saved.
    pub fn hide_traps(&self, address: Address, data: &mut [u8])
    {
        for entry in self.near(address, data.len()).filter(|entry| entry.info.enabled) {
            let BreakpointPayload::Software { original_bytes } = &entry.payload;
            if let Some((offset, original, len)) = overlap(address, data.len(), entry.info.address, original_bytes.len()) {
                data[offset..offset + len].copy_from_slice(&original_bytes[original..original + len]);
            }
        }
    }

    /// Fetch the public info for a specific breakpoint id.
    pub fn info(&self, id: BreakpointId) -> Option<BreakpointInfo>
    {
        self.by_id.get(&id).map(|entry| entry.info.clone())
    }

    /// Record that a breakpoint at the provided address was hit. The entry's hit
    /// counter is incremented only if the breakpoint is currently enabled.
    pub fn record_hit(&mut self, address: Address) -> Option<BreakpointInfo>
    {
        let id = self.id_for_kind(address, BreakpointKind::Software)?;
        let entry = self.by_id.get_mut(&id)?;
        if !entry.info.enabled {
            return None;
        }
        entry.info.hit_count = entry.info.hit_count.saturating_add(1);
        Some(entry.info.clone())
    }

    /// Drain the store, returning all entries and resetting the internal
    /// bookkeeping maps.
    pub fn drain(&mut self) -> Vec<BreakpointRecord>
    {
        self.by_address.clear();
        self.by_id.drain().map(|(_, entry)| entry).collect()
    }
}

/// Where `len` bytes at `address` and `size` bytes at `base` overlap: the offset in each, and the
/// length. Computed in `u128` so a range near the end of the address space cannot wrap.
pub(crate) fn overlap(address: Address, len: usize, base: Address, size: usize) -> Option<(usize, usize, usize)>
{
    let a = u128::from(address.value());
    let b = u128::from(base.value());
    let start = a.max(b);
    let end = (a + len as u128).min(b + size as u128);
    (start < end).then(|| ((start - a) as usize, (start - b) as usize, (end - start) as usize))
}

#[cfg(test)]
mod tests
{
    use std::collections::HashSet;

    use super::BreakpointId;

    #[test]
    fn breakpoint_id_conventions()
    {
        const ID: BreakpointId = BreakpointId::new(9);
        const RAW: u64 = ID.raw();
        assert_eq!(RAW, 9);

        let high = BreakpointId::new(u64::MAX);
        assert_eq!(BreakpointId::from(9_u64), ID);
        assert_eq!(u64::from(ID), 9_u64);
        assert_eq!(ID.to_string(), "9");
        assert!(ID < high);

        let mut set = HashSet::new();
        set.insert(ID);
        set.insert(high);
        assert_eq!(set.len(), 2);
    }
}
