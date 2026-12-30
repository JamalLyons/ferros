//! Hardware execution breakpoints: logical breakpoints whose sites are the CPU's
//! breakpoint registers instead of trap instructions in memory.
//!
//! A logical breakpoint set with [`Session::set_hardware_breakpoint`] resolves like any
//! other (address, function, `file:line`), and its hit count, hit condition, value
//! condition and log message work the same way. Its sites are never written to target
//! memory: the session programs the address of every site of every enabled hardware
//! breakpoint with [`Backend::set_hardware_breakpoints`](crate::backend::Backend::set_hardware_breakpoints)
//! (two breakpoints at one address share a slot). A backend reports a hit as
//! [`StopEvent::Breakpoint`](crate::backend::StopEvent::Breakpoint) before the instruction
//! runs, as for a trap.
//!
//! Resuming a thread stopped at a hardware site would stop it there again, so the
//! step-over of `stepping` treats one like a trap: it clears the hardware breakpoints,
//! single-steps that thread alone, and programs them again.
//!
//! The hardware has few slots ([`Backend::hardware_breakpoint_slots`](crate::backend::Backend::hardware_breakpoint_slots)).
//! Setting or enabling a breakpoint that needs more is [`DebuggerError::ResourceExhausted`]
//! and changes nothing; a source breakpoint resolved again in a new process that no longer
//! fits stays pending with that reason.

use super::location::{BreakpointLocation, BreakpointSite};
use super::stepping::{StepSite, is_stop_pending};
use super::{HitCondition, LogicalBreakpointId, Session, SessionState};
use crate::breakpoints::{BreakpointEntry, BreakpointKind};
use crate::error::{DebuggerError, Result};
use crate::types::Address;

impl Session
{
    /// Add a logical breakpoint at `location` that uses a hardware execution breakpoint
    /// instead of a trap instruction, with an optional [`HitCondition`].
    ///
    /// Behaves like [`set_breakpoint_with_condition`](Self::set_breakpoint_with_condition),
    /// except that no target memory is written: each site takes a hardware breakpoint
    /// slot.
    ///
    /// # Errors
    ///
    /// As for [`set_breakpoint_with_condition`](Self::set_breakpoint_with_condition), and
    /// [`DebuggerError::ResourceExhausted`] when its sites do not fit in the hardware
    /// breakpoint slots left (none at all on a target without them), or the backend's
    /// error programming them. On error nothing changes.
    pub fn set_hardware_breakpoint(
        &mut self,
        location: BreakpointLocation,
        hit_condition: Option<HitCondition>,
    ) -> Result<LogicalBreakpointId>
    {
        self.add_logical_breakpoint(location, hit_condition, true)
    }

    /// The addresses every enabled, resolved hardware breakpoint needs, sorted, plus
    /// `extra`.
    fn hardware_addresses(&self, extra: &[BreakpointSite]) -> Vec<Address>
    {
        let mut addresses: Vec<Address> = self
            .logical
            .iter()
            .filter(|breakpoint| breakpoint.hardware && breakpoint.enabled)
            .flat_map(|breakpoint| breakpoint.sites.iter())
            .chain(extra)
            .map(|site| site.address)
            .collect();
        addresses.sort_unstable();
        addresses.dedup();
        addresses
    }

    /// Whether an enabled hardware breakpoint has a site at `address`.
    pub(super) fn hardware_site_at(&self, address: Address) -> bool
    {
        self.logical
            .iter()
            .any(|breakpoint| breakpoint.hardware && breakpoint.enabled && breakpoint.site_at(address).is_some())
    }

    /// Whether any hardware breakpoint is programmed.
    pub(super) fn hardware_breakpoints_armed(&self) -> bool
    {
        !self.hardware_armed.is_empty()
    }

    /// Program the hardware breakpoints for every enabled hardware breakpoint and also
    /// `extra` (the sites of one about to be enabled), checking the slot count first.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ResourceExhausted`] when they do not fit, or the backend's error;
    /// the programmed set is then unchanged.
    pub(super) fn arm_hardware_sites(&mut self, extra: &[BreakpointSite]) -> Result<()>
    {
        let wanted = self.hardware_addresses(extra);
        if wanted == self.hardware_armed {
            return Ok(());
        }
        if wanted.len() > self.hardware_armed.len() {
            let slots = self.backend.hardware_breakpoint_slots()?;
            if wanted.len() > slots {
                return Err(DebuggerError::ResourceExhausted(if slots == 0 {
                    "this target has no hardware breakpoints".to_string()
                } else {
                    format!(
                        "{} hardware breakpoint addresses are needed, but the hardware has {slots} slots; delete or \
                         disable a hardware breakpoint first",
                        wanted.len()
                    )
                }));
            }
        }
        let new: Vec<Address> = wanted
            .iter()
            .copied()
            .filter(|address| !self.hardware_armed.contains(address))
            .collect();
        self.program_hardware(wanted)?;
        for address in new {
            self.note_armed(address);
        }
        Ok(())
    }

    /// A trap or hardware breakpoint was put at `address`, before the table says so. With
    /// another one already armed there, threads at the address did run into a breakpoint.
    pub(super) fn note_armed(&mut self, address: Address)
    {
        if !self.armed_site_at(address) {
            self.arrivals.armed(address);
        }
    }

    /// Program the hardware breakpoints again from the logical breakpoints, after one was
    /// disabled or deleted. With no stopped process nothing is programmed.
    pub(super) fn sync_hardware_breakpoints(&mut self) -> Result<()>
    {
        if self.state != SessionState::Stopped {
            return Ok(());
        }
        let wanted = self.hardware_addresses(&[]);
        if wanted == self.hardware_armed {
            return Ok(());
        }
        self.program_hardware(wanted)
    }

    fn program_hardware(&mut self, wanted: Vec<Address>) -> Result<()>
    {
        self.backend.set_hardware_breakpoints(&wanted)?;
        tracing::debug!(count = wanted.len(), "hardware breakpoints programmed");
        let previous = std::mem::replace(&mut self.hardware_armed, wanted);
        for address in previous {
            if !self.hardware_armed.contains(&address) {
                self.removed_traps.note(address);
            }
        }
        Ok(())
    }

    /// Clear the hardware breakpoints for a step over one of them. `rearm_hardware`
    /// programs them again.
    pub(super) fn suspend_hardware_breakpoints(&mut self) -> Result<()>
    {
        if self.hardware_armed.is_empty() {
            return Ok(());
        }
        self.program_hardware(Vec::new())
    }

    /// Program the hardware breakpoints again after a step over one of them. When that
    /// fails, every hardware breakpoint is marked disabled, since none is armed.
    pub(super) fn rearm_hardware(&mut self) -> Result<()>
    {
        let wanted = self.hardware_addresses(&[]);
        if wanted == self.hardware_armed {
            return Ok(());
        }
        if let Err(error) = self.program_hardware(wanted) {
            for breakpoint in self.logical.iter_mut().filter(|breakpoint| breakpoint.hardware) {
                breakpoint.enabled = false;
            }
            return Err(error);
        }
        Ok(())
    }

    /// Clear the target's hardware breakpoints before it is released, so it cannot stop on
    /// one with no debugger. The logical breakpoints stay.
    pub(super) fn release_hardware_breakpoints(&mut self) -> Result<()>
    {
        self.suspend_hardware_breakpoints()
    }
}

/// Taking a step-over site's trap and hardware breakpoints out of the way, and back.
impl Session
{
    /// Take `site`'s trap and hardware breakpoints out of the way of its step.
    pub(super) fn lift_site(&mut self, site: &StepSite) -> Result<()>
    {
        if let Some(entry) = &site.entry {
            self.restore_original(entry)?;
        }
        if site.hardware
            && let Err(error) = self.suspend_hardware_breakpoints()
        {
            if let Some(entry) = &site.entry
                && let Err(cleanup) = self.rearm_trap(entry)
            {
                tracing::warn!("could not put back a trap: {cleanup}");
            }
            return Err(error);
        }
        Ok(())
    }

    /// Put `site`'s trap and hardware breakpoints back after its step.
    pub(super) fn rearm(&mut self, site: &StepSite) -> Result<()>
    {
        let trap = match &site.entry {
            Some(entry) => self.rearm_trap(entry),
            None => Ok(()),
        };
        let hardware = if site.hardware { self.rearm_hardware() } else { Ok(()) };
        trap.and(hardware)
    }

    fn rearm_trap(&mut self, entry: &BreakpointEntry) -> Result<()>
    {
        let trap = self.arch()?.trap_instruction();
        if let Err(error) = self.write_backend_memory(entry.info.address, trap) {
            // Memory still contains originals. Disable the entry and all logical owners,
            // unless the program is gone (see `replaced_program`): they are for the next one.
            if !is_stop_pending(&error) {
                self.mark_disabled(entry.info.id);
            }
            return Err(error);
        }
        Ok(())
    }

    /// Whether an enabled trap or an enabled hardware breakpoint is at `pc`: a thread there
    /// is at a breakpoint, which a step or continue would step over.
    pub(super) fn armed_site_at(&self, pc: Address) -> bool
    {
        self.breakpoints
            .id_for_kind(pc, BreakpointKind::Software)
            .and_then(|id| self.breakpoints.get(id))
            .is_some_and(|entry| entry.info.enabled)
            || self.hardware_site_at(pc)
    }
}
