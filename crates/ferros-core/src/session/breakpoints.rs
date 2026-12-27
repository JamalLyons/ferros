//! The software breakpoint table.
//!
//! The session, not the backend, owns breakpoints. Inserting a software breakpoint
//! reads the original bytes at the address with `Backend::read_memory`, writes the
//! architecture's trap instruction with `Backend::write_memory`, and keeps the original
//! bytes in a [`BreakpointStore`](crate::breakpoints::BreakpointStore) entry. A
//! breakpoint is *inserted* (its trap is in memory) exactly when it is enabled.
//!
//! Logical delete/disable rolls back earlier trap writes if a later write fails. If
//! rollback itself fails, or a step-over cannot re-arm a trap, the unarmed entry and
//! every logical owner are marked disabled. Other sites can remain armed; enabling
//! the logical breakpoint again repairs them, and deleting it releases them.
//!
//! # Logical breakpoints
//!
//! On top of that internal address table, [`Session::set_breakpoint`] adds a *logical*
//! breakpoint for a [`BreakpointLocation`] (a source line, a function name or an
//! address). One logical breakpoint can resolve to several addresses (*sites*: inlined
//! copies, generic instantiations), and is listed, counted, disabled and deleted as one.
//! Each site is a software breakpoint in the address table; several logical breakpoints
//! at one address share its trap, which stays inserted while any of them is enabled.
//! The raw address-trap table is crate-internal so callers cannot mix it with logical
//! breakpoints.
//!
//! A logical breakpoint set while there is no process is *pending*. Every source
//! breakpoint is resolved again when a process is launched or attached, at its first stop,
//! so it holds across runs; a failure leaves it pending with the reason. With a stopped
//! process, a file or function no loaded image has is also kept pending and resolved
//! when a library that has it loads, also when the main executable has no debug
//! information. Address breakpoints mean nothing in another process and are deleted when
//! the process ends.
//!
//! # Hit conditions
//!
//! A logical breakpoint may carry an optional [`HitCondition`] (`== N`, `>= N`, `% N`).
//! Hit-condition evaluation and silent auto-resume live here in [`Session`], not in the
//! controller worker: `Session` owns hit counts, serial trap step-over (`StepPlan`),
//! source-line plans (`LinePlan`), and concurrent-stop draining (`pending_event` /
//! `refusal`). Evaluating inside [`Session::wait`] keeps trap step-over, source-line
//! stepping (including letting peer threads run during run-over), live breakpoint edits,
//! and concurrent stops consistent, and guarantees that no `Continued`/`Stopped` pair
//! reaches front ends for a swallowed hit.
//!
//! When a breakpoint stop hits one or more enabled logical breakpoints and none of them
//! matches its hit condition (and it is not a panic trap), the hit is counted and
//! swallowed: if an interrupt raced, `StopEvent::Interrupted` is reported; if another
//! stop is already queued in the backend, that stop is evaluated next; otherwise the
//! thread list is refreshed and execution resumes, stepping over any thread's trap first.
//!
//! A logical breakpoint may also carry a value condition ([`ValueCondition`]) and a log
//! message ([`LogMessage`]); `conditions.rs` judges them with the hit condition.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Logical breakpoint types ----`: `LogicalBreakpointId`, `HitCondition`,
//!   `LogicalBreakpoint`, `BreakpointHit`, `NO_PROCESS`, `pending_until_load`.
//! - `---- Address breakpoint table ----`: crate-internal `Session` address-table
//!   operations (`add_address_breakpoint`, `claim_site`, `remove_address_breakpoint`,
//!   `enable_address_breakpoint`, `disable_address_breakpoint`, `address_traps`,
//!   `restore_original`, `restore_all_traps`).
//! - `---- Memory trap overlay ----`: `overlap`, `TrapOriginals`, `overlay_traps`,
//!   `trap_originals`, `overlay_originals`, `write_through_breakpoints`.
//! - `---- Logical breakpoints ----`: public `Session` breakpoint operations
//!   (`set_breakpoint`, `delete_breakpoint`, `enable_breakpoint`, `disable_breakpoint`,
//!   `breakpoints`, `breakpoint`, `breakpoint_at`, `breakpoint_hit`, `insert_sites`,
//!   `release_sites`).

use std::fmt;
use std::sync::Arc;
use std::time::SystemTime;

use super::Session;
use super::location::{BreakpointLocation, BreakpointSite};
use crate::arch::Arch;
use crate::breakpoints::{
    BreakpointEntry, BreakpointId, BreakpointInfo, BreakpointKind, BreakpointPayload, BreakpointState,
};
use crate::error::{DebuggerError, Result};
use crate::symbols::SourceLookupError;
use crate::types::Address;
use crate::values::{LogMessage, ValueCondition};

// ---- Logical breakpoint types ----
/// Identifier of a logical breakpoint (see [`Session::set_breakpoint`]). Numbered from 1,
/// separately from the ids of the address table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LogicalBreakpointId(u64);

impl LogicalBreakpointId
{
    /// An identifier from its number.
    #[must_use]
    pub const fn new(raw: u64) -> Self
    {
        Self(raw)
    }

    /// The number.
    #[must_use]
    pub const fn raw(self) -> u64
    {
        self.0
    }
}

impl fmt::Display for LogicalBreakpointId
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{}", self.0)
    }
}

impl From<u64> for LogicalBreakpointId
{
    fn from(raw: u64) -> Self
    {
        Self::new(raw)
    }
}

impl From<LogicalBreakpointId> for u64
{
    fn from(id: LogicalBreakpointId) -> Self
    {
        id.raw()
    }
}

/// When a logical breakpoint's hit stops the program, judged against its 1-based hit
/// count (after incrementing for the hit that just occurred).
///
/// A breakpoint with no hit condition (`None`) stops on every hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HitCondition
{
    /// Stop only on the `n`-th hit (`hit_count == n`).
    Equal(u64),
    /// Stop on the `n`-th hit and every hit after (`hit_count >= n`).
    GreaterOrEqual(u64),
    /// Stop on every `n`-th hit (`hit_count % n == 0`). `n` must be at least 1.
    Multiple(u64),
}

impl HitCondition
{
    /// Whether `hit_count` (1-based) satisfies this condition.
    #[must_use]
    pub const fn matches(self, hit_count: u64) -> bool
    {
        match self {
            Self::Equal(n) => hit_count == n,
            Self::GreaterOrEqual(n) => hit_count >= n,
            Self::Multiple(n) => n > 0 && hit_count > 0 && hit_count.is_multiple_of(n),
        }
    }

    /// Reject invalid parameters (`Multiple(0)`).
    pub(super) fn validate(self) -> Result<()>
    {
        if matches!(self, Self::Multiple(0)) {
            return Err(DebuggerError::InvalidArgument(
                "hit condition modulo must be at least 1".to_owned(),
            ));
        }
        Ok(())
    }
}

impl fmt::Display for HitCondition
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self {
            Self::Equal(n) => write!(f, "== {n}"),
            Self::GreaterOrEqual(n) => write!(f, ">= {n}"),
            Self::Multiple(n) => write!(f, "% {n}"),
        }
    }
}

/// A logical breakpoint: one requested location and every address it resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicalBreakpoint
{
    /// Its identifier.
    pub id: LogicalBreakpointId,
    /// What was asked for.
    pub location: BreakpointLocation,
    /// Whether it is meant to trap. `true` only when every site is armed (or, while
    /// pending, once resolved). Cleared if any site cannot be re-armed; other sites may
    /// still trap until it is deleted or enabled again.
    pub enabled: bool,
    /// Stops at any of its sites while it was enabled, over every run.
    pub hit_count: u64,
    /// When a hit stops the program; `None` stops on every hit.
    pub hit_condition: Option<HitCondition>,
    /// A value that must satisfy a comparison for a hit to stop (or log); `None` for none.
    /// Judged only for hits that pass `hit_condition`.
    pub condition: Option<ValueCondition>,
    /// A logpoint's message: a hit that passes both conditions prints this and does not
    /// stop (see [`Session::take_logpoint_messages`]). `None` for a breakpoint that stops.
    pub log_message: Option<LogMessage>,
    /// When `Some`, this logpoint aggregates hits into a [`super::LogpointReport`] flushed
    /// at the next stop or exit instead of streaming one message per hit.
    pub log_collect: Option<super::LogCollect>,
    /// The addresses it resolved to in the current process, sorted. Empty while pending.
    pub sites: Vec<BreakpointSite>,
    /// Why it has no sites: `None` once resolved in the current process, otherwise the
    /// reason (no process yet, or the lookup error of the last attempt).
    pub pending: Option<String>,
    /// Whether its sites are hardware execution breakpoints (see
    /// [`Session::set_hardware_breakpoint`]) rather than trap instructions in memory.
    pub hardware: bool,
}

impl LogicalBreakpoint
{
    /// Its site at `address`, if it has one.
    #[must_use]
    pub fn site_at(&self, address: Address) -> Option<&BreakpointSite>
    {
        self.sites.iter().find(|site| site.address == address)
    }
}

/// A stop at a logical breakpoint, as returned by [`Session::breakpoint_hit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakpointHit
{
    /// The logical breakpoint that stopped the program.
    pub id: LogicalBreakpointId,
    /// The thread that hit it.
    pub thread: crate::types::ThreadId,
    /// The site it stopped at: its address, function and source line, exactly as the
    /// breakpoint reported them when it was resolved.
    pub site: BreakpointSite,
    /// Why its value condition could not be judged, when that is why it stopped.
    pub condition_error: Option<String>,
}

/// Pending reason of a breakpoint set while there is no process.
pub(super) const NO_PROCESS: &str = "the program is not running";

/// The pending reason for `error` when it means only that no loaded image has the
/// location yet: a `file:line` naming an unknown file or a function name matching
/// nothing, or either one when the main executable has no debug information (the reason then
/// says so, not that the name is unknown). A library loaded later may have it, so the
/// breakpoint is kept pending and resolved on load. `None` for any other error.
pub(super) fn pending_until_load(error: &DebuggerError) -> Option<String>
{
    match error {
        DebuggerError::SourceLookup(SourceLookupError::UnknownFile { .. } | SourceLookupError::UnknownFunction { .. }) => {
            Some(format!("{error} in the loaded images; it may resolve when a library loads"))
        }
        // From a location's search, only ever the main executable's (`Session::resolve_location`).
        DebuggerError::NoDebugInfo { .. } => Some(format!("{error}; it may resolve when a library loads")),
        _ => None,
    }
}

// ---- Address breakpoint table ----
impl Session
{
    /// Architecture knowledge for the target, as its backend configured it
    /// ([`Backend::arch`](crate::backend::Backend::arch)). The single source of every
    /// architecture decision the session makes: trap bytes, pc after a trap, pointer
    /// stripping and unwind conventions.
    pub(super) fn arch(&self) -> Result<Arc<dyn Arch>>
    {
        Ok(self.backend.arch()?)
    }

    /// Add a software breakpoint at `address` and insert its trap. Unit tests use it
    /// to drive the address table directly; callers set logical breakpoints.
    ///
    /// If a software breakpoint already exists at the address, its id and enabled state
    /// are preserved. An armed temporary trap at the address becomes a user breakpoint
    /// and survives cleanup.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, [`DebuggerError::Backend`] with `BackendError::Unsupported` for an
    /// architecture without trap support, [`DebuggerError::InvalidArgument`] if the trap
    /// would overlap another breakpoint's trap, or the backend's error from reading or
    /// writing memory (the table is then unchanged).
    #[cfg(test)]
    pub(crate) fn add_address_breakpoint(&mut self, address: Address) -> Result<BreakpointId>
    {
        self.require_stopped()?;
        let id = self.add_software_breakpoint(address)?;
        self.claim_site(id);
        Ok(id)
    }

    /// Promote any internal or pending-cleanup trap at `id` to a user-owned breakpoint
    /// so later cleanup (such as `retry_line_cleanup`) does not disable or remove it.
    fn claim_site(&mut self, id: BreakpointId)
    {
        if let Some(plan) = &mut self.line_plan {
            plan.claim_site(id);
        }
        if let Some(exits) = &mut self.handler_exits {
            exits.claim_site(id);
        }
        self.panic_hooks.claim_site(id);
        if let Some(hook) = &mut self.image_load_hook {
            hook.claim_site(id);
        }
    }

    pub(super) fn add_software_breakpoint(&mut self, address: Address) -> Result<BreakpointId>
    {
        self.require_stopped()?;
        if let Some(existing) = self.breakpoints.id_for_kind(address, BreakpointKind::Software) {
            return Ok(existing);
        }

        let trap = self.arch()?.trap_instruction();
        // A trap that overlaps another breakpoint's trap would save trap bytes as its
        // "original" bytes and corrupt the instruction when both are removed.
        let trap_len = trap.len() as u64;
        if let Some(other) =
            self.breakpoints.list().into_iter().find(|info| {
                info.kind == BreakpointKind::Software && info.address.value().abs_diff(address.value()) < trap_len
            })
        {
            return Err(DebuggerError::InvalidArgument(format!(
                "a breakpoint at 0x{:016x} would overlap the breakpoint at 0x{:016x}",
                address.value(),
                other.address.value()
            )));
        }
        let original = self.backend.read_memory(address, trap.len())?;
        if original.len() != trap.len() {
            return Err(DebuggerError::InvalidArgument(format!(
                "read {} bytes instead of {} at 0x{:016x} to insert a breakpoint",
                original.len(),
                trap.len(),
                address.value()
            )));
        }
        self.write_backend_memory(address, trap)?;

        let mut info = BreakpointInfo::new(BreakpointId::new(0), address, BreakpointKind::Software);
        info.state = BreakpointState::Resolved;
        info.enabled = true;
        info.resolved_at = Some(SystemTime::now());
        Ok(self.breakpoints.insert(BreakpointEntry {
            info,
            payload: BreakpointPayload::Software {
                original_bytes: original,
            },
        }))
    }

    /// Remove a breakpoint, restoring the original bytes if its trap is inserted.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, [`DebuggerError::BreakpointIdNotFound`] for an unknown id, or the
    /// backend's error from writing memory (the breakpoint then stays in the table).
    pub(crate) fn remove_address_breakpoint(&mut self, id: BreakpointId) -> Result<()>
    {
        self.require_stopped()?;
        let entry = self.entry(id)?.clone();
        if entry.info.enabled {
            self.restore_original(&entry)?;
        }
        self.breakpoints.remove(id);
        Ok(())
    }

    /// Re-insert a disabled breakpoint's trap. Enabling an already-enabled breakpoint
    /// still claims any pending internal cleanup at its site.
    ///
    /// The original bytes saved when the breakpoint was added are kept; memory is not
    /// read again.
    ///
    /// # Errors
    ///
    /// As for `remove_address_breakpoint`; on a failed write the breakpoint stays disabled.
    pub(crate) fn enable_address_breakpoint(&mut self, id: BreakpointId) -> Result<()>
    {
        self.require_stopped()?;
        if !self.entry(id)?.info.enabled {
            self.enable_software_breakpoint(id)?;
        }
        self.claim_site(id);
        Ok(())
    }

    fn enable_software_breakpoint(&mut self, id: BreakpointId) -> Result<()>
    {
        let address = self.entry(id)?.info.address;
        let trap = self.arch()?.trap_instruction();
        self.write_backend_memory(address, trap)?;
        if let Some(entry) = self.breakpoints.get_mut(id) {
            entry.info.state = BreakpointState::Resolved;
            entry.info.enabled = true;
            entry.info.resolved_at = Some(SystemTime::now());
        }
        Ok(())
    }

    /// Restore a breakpoint's original bytes and keep it in the table, disabled.
    /// Disabling a disabled breakpoint does nothing. Every logical breakpoint with a
    /// site at this address is disabled too, since that site no longer traps.
    ///
    /// # Errors
    ///
    /// As for `remove_address_breakpoint`; on a failed write the breakpoint stays enabled.
    pub(crate) fn disable_address_breakpoint(&mut self, id: BreakpointId) -> Result<()>
    {
        self.require_stopped()?;
        let entry = self.entry(id)?.clone();
        if !entry.info.enabled {
            return Ok(());
        }
        self.restore_original(&entry)?;
        self.mark_disabled(id);
        Ok(())
    }

    /// Information about one entry in the internal address-trap table.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, or
    /// [`DebuggerError::BreakpointIdNotFound`] for an unknown id.
    #[cfg(test)]
    pub(crate) fn address_breakpoint_info(&self, id: BreakpointId) -> Result<BreakpointInfo>
    {
        self.require_process()?;
        self.breakpoints
            .info(id)
            .ok_or_else(|| DebuggerError::BreakpointIdNotFound(id.raw()))
    }

    /// Every entry in the internal address-trap table, ordered by id. Empty when there is
    /// no process.
    ///
    /// Test-only escape hatch, built only with the `test-util` feature, for verifying
    /// that internal traps (step-over, return, exit, panic, image-load) were cleaned up
    /// or shared as expected. Embedders use [`Session::breakpoints`].
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn address_traps(&self) -> Vec<BreakpointInfo>
    {
        let mut list = self.breakpoints.list();
        list.sort_by_key(|info| info.id.raw());
        list
    }

    fn entry(&self, id: BreakpointId) -> Result<&BreakpointEntry>
    {
        self.breakpoints
            .get(id)
            .ok_or_else(|| DebuggerError::BreakpointIdNotFound(id.raw()))
    }

    pub(super) fn mark_disabled(&mut self, id: BreakpointId)
    {
        if let Some(entry) = self.breakpoints.get_mut(id) {
            entry.info.state = BreakpointState::Disabled;
            entry.info.enabled = false;
            let address = entry.info.address;
            for breakpoint in &mut self.logical {
                if !breakpoint.hardware && breakpoint.site_at(address).is_some() {
                    breakpoint.enabled = false;
                }
            }
        }
    }

    /// Write a software breakpoint's saved original bytes back to memory.
    pub(super) fn restore_original(&mut self, entry: &BreakpointEntry) -> Result<()>
    {
        let BreakpointPayload::Software { original_bytes } = &entry.payload;
        self.write_backend_memory(entry.info.address, original_bytes)?;
        // Every way a trap leaves memory comes here, so its late stop is known for what it is.
        self.removed_traps.note(entry.info.address);
        // With its trap gone, a stopped handler cannot return to it as a rendezvous; a
        // trap enabled there later counts its hits.
        if self
            .handler_return
            .as_ref()
            .is_some_and(|pending| pending.address() == entry.info.address)
        {
            self.handler_return = None;
        }
        Ok(())
    }

    /// Restore every inserted trap, marking each restored breakpoint disabled.
    ///
    /// # Errors
    ///
    /// Stops at the first failed write and returns its error. Already restored entries
    /// and all their logical owners are disabled; remaining traps stay inserted.
    pub(super) fn restore_all_traps(&mut self) -> Result<()>
    {
        let mut inserted: Vec<BreakpointEntry> = self
            .breakpoints
            .list()
            .into_iter()
            .filter(|info| info.enabled)
            .filter_map(|info| self.breakpoints.get(info.id).cloned())
            .collect();
        inserted.sort_by_key(|entry| entry.info.id.raw());
        for entry in inserted {
            self.restore_original(&entry)?;
            self.mark_disabled(entry.info.id);
        }
        Ok(())
    }
}

// ---- Memory trap overlay ----
// Compute overlaps in u128 so a range near the address-space end cannot wrap.
fn overlap(
    address: crate::types::Address,
    len: usize,
    base: crate::types::Address,
    size: usize,
) -> Option<(usize, usize, usize)>
{
    let a = u128::from(address.value());
    let b = u128::from(base.value());
    let start = a.max(b);
    let end = (a + len as u128).min(b + size as u128);
    (start < end).then(|| ((start - a) as usize, (start - b) as usize, (end - start) as usize))
}

/// The saved original bytes of every enabled software breakpoint, by trap address, so
/// memory read past the session (the stack unwinder's) can hide traps too.
pub(super) type TrapOriginals = Vec<(crate::types::Address, Vec<u8>)>;

/// Replace the trap bytes in `data`, read at `address`, with their saved originals.
pub(super) fn overlay_traps(traps: &TrapOriginals, address: crate::types::Address, data: &mut [u8])
{
    for (base, original_bytes) in traps {
        if let Some((offset, original, len)) = overlap(address, data.len(), *base, original_bytes.len()) {
            data[offset..offset + len].copy_from_slice(&original_bytes[original..original + len]);
        }
    }
}

impl Session
{
    pub(super) fn trap_originals(&self) -> TrapOriginals
    {
        self.breakpoints
            .list()
            .into_iter()
            .filter(|info| info.enabled)
            .filter_map(|info| match self.breakpoints.get(info.id) {
                Some(BreakpointEntry {
                    payload: BreakpointPayload::Software { original_bytes },
                    ..
                }) => Some((info.address, original_bytes.clone())),
                _ => None,
            })
            .collect()
    }

    pub(super) fn overlay_originals(&self, address: crate::types::Address, data: &mut [u8])
    {
        overlay_traps(&self.trap_originals(), address, data);
    }

    pub(super) fn write_through_breakpoints(&mut self, address: crate::types::Address, data: &[u8]) -> Result<()>
    {
        let mut written = data.to_vec();
        let mut updates = Vec::new();
        for info in self.breakpoints.list() {
            let Some(mut entry) = self.breakpoints.get(info.id).cloned() else {
                continue;
            };
            if let BreakpointPayload::Software { original_bytes } = &mut entry.payload
                && let Some((offset, original, len)) = overlap(address, data.len(), info.address, original_bytes.len())
            {
                original_bytes[original..original + len].copy_from_slice(&data[offset..offset + len]);
                if info.enabled {
                    let trap = self.arch()?.trap_instruction();
                    written[offset..offset + len].copy_from_slice(&trap[original..original + len]);
                }
                updates.push(entry);
            }
        }
        self.write_backend_memory(address, &written)?;
        for entry in updates {
            if let Some(stored) = self.breakpoints.get_mut(entry.info.id) {
                *stored = entry;
            }
        }
        Ok(())
    }
}

// ---- Logical breakpoints ----
impl Session
{
    /// Add a logical breakpoint at `location` and insert a trap at each of its sites.
    ///
    /// With a stopped process the location is resolved immediately. A `file:line` location
    /// naming a file no currently loaded image has (`SourceLookupError::UnknownFile`), or a
    /// function name no loaded image has (`SourceLookupError::UnknownFunction`), is kept
    /// pending and the dynamic image-load hook is armed so it resolves when a library
    /// that has it loads. When the main executable has no debug information
    /// ([`DebuggerError::NoDebugInfo`]), the same happens, and the pending reason names it and
    /// how to rebuild it. Any other lookup error adds nothing. With no process, a source
    /// location is kept pending and resolved when a process is launched or attached.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotStopped`] while running; [`DebuggerError::NotAttached`] for an
    /// address with no process; [`DebuggerError::SourceLookup`] for an ambiguous file, an
    /// invalid or ambiguous function name, or a line with no code at or after it; the main
    /// image's symbol-loading error other than missing debug information; or an error
    /// inserting a trap (overlapping trap, unsupported architecture, or memory read/write
    /// failure; traps already inserted are removed).
    pub fn set_breakpoint(&mut self, location: BreakpointLocation) -> Result<LogicalBreakpointId>
    {
        self.set_breakpoint_with_condition(location, None)
    }

    /// Add a logical breakpoint at `location` with an optional [`HitCondition`].
    ///
    /// Behaves like [`set_breakpoint`](Self::set_breakpoint), rejecting an invalid
    /// condition (such as [`HitCondition::Multiple`]`(0)`) before resolving or writing
    /// traps.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::InvalidArgument`] for an invalid hit condition, or any error
    /// [`set_breakpoint`](Self::set_breakpoint) returns.
    pub fn set_breakpoint_with_condition(
        &mut self,
        location: BreakpointLocation,
        hit_condition: Option<HitCondition>,
    ) -> Result<LogicalBreakpointId>
    {
        self.add_logical_breakpoint(location, hit_condition, false)
    }

    /// Add a logical breakpoint, with hardware sites when `hardware` is set.
    pub(super) fn add_logical_breakpoint(
        &mut self,
        location: BreakpointLocation,
        hit_condition: Option<HitCondition>,
        hardware: bool,
    ) -> Result<LogicalBreakpointId>
    {
        if let Some(condition) = hit_condition {
            condition.validate()?;
        }
        let (sites, pending) = match self.state {
            super::SessionState::Running => return Err(DebuggerError::NotStopped),
            super::SessionState::Stopped => match self.resolve_location(&location) {
                Ok(sites) => {
                    self.arm_sites(hardware, &sites)?;
                    (sites, None)
                }
                Err(error) => match pending_until_load(&error) {
                    Some(reason) => (Vec::new(), Some(reason)),
                    None => return Err(error),
                },
            },
            super::SessionState::NotStarted | super::SessionState::Exited => {
                if matches!(location, BreakpointLocation::Address(_)) {
                    return Err(DebuggerError::NotAttached);
                }
                (Vec::new(), Some(NO_PROCESS.to_owned()))
            }
        };
        let is_pending = pending.is_some();
        self.next_logical = self.next_logical.wrapping_add(1);
        let id = LogicalBreakpointId(self.next_logical);
        self.logical.push(LogicalBreakpoint {
            id,
            location,
            enabled: true,
            hit_count: 0,
            hit_condition,
            condition: None,
            log_message: None,
            log_collect: None,
            sites,
            pending,
            hardware,
        });
        if is_pending && self.state == super::SessionState::Stopped {
            self.sync_image_load_hook();
        }
        Ok(id)
    }

    /// Set or clear the [`HitCondition`] of an existing logical breakpoint.
    ///
    /// Pass `None` to clear the condition so every hit stops again. Changing the
    /// condition does not reset `hit_count`.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotStopped`] while running, [`DebuggerError::InvalidArgument`]
    /// for an invalid condition (such as [`HitCondition::Multiple`]`(0)`), or
    /// [`DebuggerError::BreakpointIdNotFound`] for an unknown id.
    pub fn set_breakpoint_hit_condition(
        &mut self,
        id: LogicalBreakpointId,
        hit_condition: Option<HitCondition>,
    ) -> Result<()>
    {
        self.require_not_running()?;
        if let Some(condition) = hit_condition {
            condition.validate()?;
        }
        let index = self.logical_index(id)?;
        self.logical[index].hit_condition = hit_condition;
        Ok(())
    }

    /// Delete a logical breakpoint, removing the traps no other logical breakpoint uses.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotStopped`] while running, [`DebuggerError::BreakpointIdNotFound`]
    /// for an unknown id, or an error restoring a trap. The breakpoint is kept and
    /// earlier writes are rolled back, preserving its sites and table entries. If a
    /// rollback write also fails, that site and every logical owner are marked disabled
    /// (other sites may remain armed); the original restoration error is returned.
    pub fn delete_breakpoint(&mut self, id: LogicalBreakpointId) -> Result<()>
    {
        self.require_not_running()?;
        let index = self.logical_index(id)?;
        if self.logical[index].hardware {
            let removed = self.logical.remove(index);
            if let Err(error) = self.sync_hardware_breakpoints() {
                self.logical.insert(index, removed);
                return Err(error);
            }
        } else {
            // Also for a disabled breakpoint: a trap entry it shared with breakpoints since
            // deleted must not outlive the last of them.
            let addresses = self.site_addresses(index);
            self.release_sites(id, &addresses)?;
            self.logical.remove(index);
        }
        if self.state == super::SessionState::Stopped {
            self.sync_image_load_hook();
        }
        Ok(())
    }

    /// Enable a logical breakpoint: insert the traps of its sites, resolving it first if
    /// it is pending and there is a process. Enabling an enabled breakpoint does nothing.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotStopped`] while running, [`DebuggerError::BreakpointIdNotFound`]
    /// for an unknown id, the lookup error of a pending breakpoint, or an error inserting
    /// a trap; the breakpoint then stays disabled.
    pub fn enable_breakpoint(&mut self, id: LogicalBreakpointId) -> Result<()>
    {
        self.require_not_running()?;
        let index = self.logical_index(id)?;
        if self.logical[index].enabled {
            return Ok(());
        }
        if self.state == super::SessionState::Stopped {
            let sites = if self.logical[index].pending.is_some() {
                let location = self.logical[index].location.clone();
                match self.resolve_location(&location) {
                    Ok(sites) => sites,
                    Err(error) => {
                        let Some(reason) = pending_until_load(&error) else {
                            return Err(error);
                        };
                        self.logical[index].pending = Some(reason);
                        self.logical[index].enabled = true;
                        self.sync_image_load_hook();
                        return Ok(());
                    }
                }
            } else {
                self.logical[index].sites.clone()
            };
            self.arm_sites(self.logical[index].hardware, &sites)?;
            let breakpoint = &mut self.logical[index];
            breakpoint.sites = sites;
            breakpoint.pending = None;
            self.sync_image_load_hook();
        }
        self.logical[index].enabled = true;
        Ok(())
    }

    /// Disable a logical breakpoint: restore the traps no other enabled logical breakpoint
    /// uses, keeping its sites. Disabling a disabled breakpoint does nothing.
    ///
    /// # Errors
    ///
    /// As for [`delete_breakpoint`](Self::delete_breakpoint): a failed write rolls back
    /// earlier sites and keeps the breakpoint enabled, unless rollback also fails, in
    /// which case logical owners of any unarmed site are marked disabled.
    pub fn disable_breakpoint(&mut self, id: LogicalBreakpointId) -> Result<()>
    {
        self.require_not_running()?;
        let index = self.logical_index(id)?;
        if let Some(intent) = &mut self.detach_intent {
            intent.retain(|&enabled| enabled != id);
        }
        if !self.logical[index].enabled {
            return Ok(());
        }
        if self.logical[index].hardware {
            self.logical[index].enabled = false;
            if let Err(error) = self.sync_hardware_breakpoints() {
                self.logical[index].enabled = true;
                return Err(error);
            }
            return Ok(());
        }
        let addresses = self.site_addresses(index);
        self.release_sites(id, &addresses)?;
        self.logical[index].enabled = false;
        Ok(())
    }

    /// Every breakpoint, ordered by id.
    #[must_use]
    pub fn breakpoints(&self) -> &[LogicalBreakpoint]
    {
        &self.logical
    }

    /// Look up one breakpoint by id.
    #[must_use]
    pub fn breakpoint(&self, id: LogicalBreakpointId) -> Option<&LogicalBreakpoint>
    {
        self.logical.iter().find(|breakpoint| breakpoint.id == id)
    }

    /// The enabled breakpoint with the lowest id that has a site at `address`: the one a
    /// breakpoint stop at `address` belongs to. When several enabled breakpoints share
    /// `address`, one whose hit condition matches its current `hit_count` is preferred.
    #[must_use]
    pub fn breakpoint_at(&self, address: Address) -> Option<&LogicalBreakpoint>
    {
        self.logical
            .iter()
            .find(|breakpoint| {
                breakpoint.enabled
                    && breakpoint.site_at(address).is_some()
                    && breakpoint
                        .hit_condition
                        .is_none_or(|condition| condition.matches(breakpoint.hit_count))
            })
            .or_else(|| {
                self.logical
                    .iter()
                    .find(|breakpoint| breakpoint.enabled && breakpoint.sites.iter().any(|site| site.address == address))
            })
    }

    /// The logical breakpoint the last stop belongs to, when it was a breakpoint stop at
    /// one of its sites.
    #[must_use]
    pub fn breakpoint_hit(&self) -> Option<BreakpointHit>
    {
        let crate::backend::StopEvent::Breakpoint { thread, pc } = self.last_stop.as_ref()? else {
            return None;
        };
        let (judged, condition_error) = self.judged_hit(*thread, *pc);
        let breakpoint = judged
            .and_then(|id| self.logical.iter().find(|breakpoint| breakpoint.id == id))
            .or_else(|| self.breakpoint_at(*pc))?;
        Some(BreakpointHit {
            id: breakpoint.id,
            thread: *thread,
            site: breakpoint.site_at(*pc)?.clone(),
            condition_error,
        })
    }

    /// Count a breakpoint stop at `address` for every enabled logical breakpoint there.
    pub(super) fn record_logical_hit(&mut self, address: Address)
    {
        for breakpoint in &mut self.logical {
            if breakpoint.enabled && breakpoint.sites.iter().any(|site| site.address == address) {
                breakpoint.hit_count = breakpoint.hit_count.saturating_add(1);
            }
        }
    }

    /// The process ended: address breakpoints are deleted, the others become pending.
    pub(super) fn forget_logical_sites(&mut self)
    {
        self.logical
            .retain(|breakpoint| !matches!(breakpoint.location, BreakpointLocation::Address(_)));
        for breakpoint in &mut self.logical {
            breakpoint.sites.clear();
            breakpoint.pending = Some(NO_PROCESS.to_owned());
        }
    }

    /// Resolve every logical breakpoint in a new process at its first stop. A failure
    /// leaves that breakpoint pending with the reason; it never fails the launch.
    pub(super) fn resolve_logical_breakpoints(&mut self)
    {
        for index in 0..self.logical.len() {
            let location = self.logical[index].location.clone();
            let resolved = self.resolve_location(&location).and_then(|sites| {
                if self.logical[index].enabled {
                    self.arm_sites(self.logical[index].hardware, &sites)?;
                }
                Ok(sites)
            });
            let breakpoint = &mut self.logical[index];
            match resolved {
                Ok(sites) => {
                    breakpoint.sites = sites;
                    breakpoint.pending = None;
                }
                Err(error) => {
                    tracing::debug!("breakpoint {} at {} stays pending: {error}", breakpoint.id.raw(), location);
                    breakpoint.sites.clear();
                    breakpoint.pending = Some(pending_until_load(&error).unwrap_or_else(|| error.to_string()));
                }
            }
        }
    }

    pub(super) fn require_not_running(&self) -> Result<()>
    {
        if self.state == super::SessionState::Running {
            Err(DebuggerError::NotStopped)
        } else {
            Ok(())
        }
    }

    pub(super) fn logical_index(&self, id: LogicalBreakpointId) -> Result<usize>
    {
        self.logical
            .iter()
            .position(|breakpoint| breakpoint.id == id)
            .ok_or_else(|| DebuggerError::BreakpointIdNotFound(id.raw()))
    }

    fn site_addresses(&self, index: usize) -> Vec<Address>
    {
        self.logical[index].sites.iter().map(|site| site.address).collect()
    }

    /// Arm every site: hardware breakpoints when `hardware` is set (see
    /// `hardware_breakpoints`), otherwise traps (`insert_sites`). All or nothing.
    pub(super) fn arm_sites(&mut self, hardware: bool, sites: &[BreakpointSite]) -> Result<()>
    {
        if hardware {
            self.arm_hardware_sites(sites)
        } else {
            self.insert_sites(sites)
        }
    }

    /// Insert (or re-enable) a trap at every site and claim any pending internal cleanup
    /// on them. All or nothing: on an error, the traps this call inserted or enabled are
    /// taken out again. If a rollback write fails, a warning is logged and the store
    /// keeps the armed entry so it stays consistent with target memory.
    pub(super) fn insert_sites(&mut self, sites: &[BreakpointSite]) -> Result<()>
    {
        let mut added = Vec::new();
        let mut enabled = Vec::new();
        let mut claimed = Vec::with_capacity(sites.len());
        let mut result = Ok(());
        for site in sites {
            match self.breakpoints.id_for_kind(site.address, BreakpointKind::Software) {
                Some(id) if self.breakpoints.info(id).is_some_and(|info| info.enabled) => {
                    claimed.push(id);
                }
                Some(id) => match self.enable_software_breakpoint(id) {
                    Ok(()) => {
                        enabled.push(id);
                        claimed.push(id);
                    }
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                },
                None => match self.add_software_breakpoint(site.address) {
                    Ok(id) => {
                        added.push(id);
                        claimed.push(id);
                    }
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                },
            }
        }
        if result.is_err() {
            for id in added.into_iter().rev() {
                if let Err(rollback_error) = self.remove_address_breakpoint(id) {
                    tracing::warn!("could not roll back inserted breakpoint {}: {rollback_error}", id.raw());
                }
            }
            for id in enabled.into_iter().rev() {
                if let Err(rollback_error) = self.disable_address_breakpoint(id) {
                    tracing::warn!("could not roll back re-enabled breakpoint {}: {rollback_error}", id.raw());
                }
            }
            return result;
        }
        for id in claimed {
            self.claim_site(id);
        }
        Ok(())
    }

    /// Take out the traps at `addresses` that no enabled logical breakpoint other than
    /// `owner` uses: removed when no other logical breakpoint has a site there, otherwise
    /// disabled. Write originals before changing the table so failure can roll back
    /// without losing ids, metadata, or the original bytes.
    fn release_sites(&mut self, owner: LogicalBreakpointId, addresses: &[Address]) -> Result<()>
    {
        let mut released: Vec<(BreakpointEntry, bool)> = Vec::new();
        let mut demoted_panics: Vec<(Address, bool)> = Vec::new();
        let mut demoted_image_loads: Vec<(Address, bool)> = Vec::new();
        for &address in addresses {
            let others = self.logical.iter().filter(|breakpoint| {
                breakpoint.id != owner && !breakpoint.hardware && breakpoint.sites.iter().any(|site| site.address == address)
            });
            let (mut shared, mut enabled) = (false, false);
            for other in others {
                shared = true;
                enabled |= other.enabled;
            }
            if enabled {
                continue;
            }
            let mut held_internally = false;
            if self.is_panic_trap(address) {
                demoted_panics.push((address, shared));
                held_internally = true;
            }
            if self.is_image_load_trap(address) {
                demoted_image_loads.push((address, shared));
                held_internally = true;
            }
            if held_internally {
                continue;
            }
            let Some(id) = self.breakpoints.id_for_kind(address, BreakpointKind::Software) else {
                continue;
            };
            let entry = self.entry(id)?.clone();
            if entry.info.enabled
                && let Err(error) = self.restore_original(&entry)
            {
                for (previous, _) in released.iter().rev().filter(|(entry, _)| entry.info.enabled) {
                    let rollback = self
                        .arch()
                        .and_then(|arch| self.write_backend_memory(previous.info.address, arch.trap_instruction()));
                    if let Err(rollback_error) = rollback {
                        self.mark_disabled(previous.info.id);
                        tracing::warn!("could not roll back breakpoint {}: {rollback_error}", previous.info.id.raw());
                    }
                }
                return Err(error);
            }
            released.push((entry, shared));
        }
        for (entry, shared) in released {
            if shared {
                self.mark_disabled(entry.info.id);
            } else {
                self.breakpoints.remove(entry.info.id);
            }
        }
        for (address, shared) in demoted_panics {
            self.panic_hooks.demote_owner(address, shared);
        }
        for (address, shared) in demoted_image_loads {
            if let Some(hook) = &mut self.image_load_hook {
                hook.demote_owner(address, shared);
            }
        }
        Ok(())
    }
}
