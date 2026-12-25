//! Hold threads born during a default-`Suspend` resume.
//!
//! XNU's `thread_create_running` starts a pthread with no user suspend count, so a
//! snapshot of `task_threads` cannot keep a thread created after `task_resume` stopped.
//! Before such a resume, the backend plants a `brk` on the first instruction of
//! `libsystem_pthread`'s `_thread_start` and `_start_wqthread`. The exception loop
//! `thread_suspend`s the newborn and answers the breakpoint. The original instruction
//! is restored before that thread is allowed to run. Every other thread stays
//! suspended until that instruction has completed and the trap is back, so none of
//! them can pass the restored entry. A continue of every thread restores the bytes
//! first and does not single-step.
//!
//! Addresses come from the loaded image's own slice (UUID, CPU type, and CPU subtype).
//! Before dyld has published `libsystem_pthread`, the resume breakpoints the
//! executable entry and arms those pthread entries when that entry is reached,
//! before the original instruction runs. A one-instruction step may resume when
//! the entry cannot be located yet. Once the image is published, failing to
//! install the traps fails the resume. A software breakpoint at an armed entry
//! is reported to the client, and that newborn stays suspended.
//!
//! The traps are invisible to the engine. `read_memory` shows the original
//! instruction under a trap. A write over a trap updates the instruction the trap
//! stands for, so a software breakpoint the engine plants there survives the trap
//! being removed. A thread that existed before the resume and was told to
//! `Continue` is not held when it enters an entry again, as a reused workqueue
//! thread does: its first instruction (`stp xzr, xzr, [sp, #-16]!`) is emulated
//! and the thread goes on.
//!
//! ## Modules
//!
//! - `mod.rs` (this file): `BirthPolicy`, byte patches, and entry emulation.
//! - `sites.rs`: where the traps go. Site resolution (`resolve_sites`, `resolve_main_entry`) over
//!   the shared Mach-O header and slice helpers in `crate::macho`.
//! - `tests.rs`: unit tests.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Constants ----`: the `brk` and `stp` encodings.
//! - `---- Types ----`: `BirthEntryWrite`, `BirthInstallError`, `BirthSite`, `BirthSiteUpdate`, `BirthWrite`.
//! - `---- BirthPolicy ----`: stop classification (`is_birth_breakpoint`, `is_notifier`,
//!   `running_thread_entry`, `emulate_entry`); masking engine reads and writes (`mask_read`,
//!   `plan_engine_write`, `commit_engine_write`); held, stepping-off and frozen threads
//!   (`hold`, `note_step_off`, `take_frozen`, `take_owned`, `into_rights`); trap installation (`arm`,
//!   `install_entries`, the entry-notifier bridge) and removal (`disarm`, `disarm_address`,
//!   `rearm_except`, `rearm_all`).
//! - `---- Patches and entry emulation ----`: `patch`, `overlap`, `emulate_entry_writes` (byte patches and the emulated `stp`).

use ferros_core::backend::StopEvent;
use ferros_core::types::{Address, ProcessId, Registers};
use ferros_core::{BackendError, BackendResult};
use libc::{mach_port_t, thread_act_t};

use crate::error::reword;
use crate::exception::PlantedTraps;
use crate::memory::write_memory_all_or_nothing;
#[cfg(target_arch = "aarch64")]
use crate::memory::{read_memory_into, restore_failed_write, write_memory};
use crate::task::backend_error;

mod sites;
#[cfg(test)]
mod tests;

use sites::{read_word, resolve_main_entry, resolve_sites};

// ---- Constants ----
/// `brk #0`, the same trap the engine plants for software breakpoints.
pub(crate) const BRK: [u8; 4] = [0x00, 0x00, 0x20, 0xD4];

/// `stp xzr, xzr, [sp, #-16]!`, the first instruction of both pthread entries.
const STP_XZR_XZR_PREDEC: [u8; 4] = [0xff, 0x7f, 0xbf, 0xa9];

// ---- Types ----
/// Write boundaries of pthread entry emulation, exposed for integration tests.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BirthEntryWrite
{
    /// The stack store and its cache flush.
    Stack,
    /// The general-purpose register update.
    GeneralRegisters,
    /// The NEON register update.
    NeonRegisters,
    /// Restoring the general-purpose registers after a NEON failure.
    RestoreGeneralRegisters,
}

/// Why a birth trap could not be installed. The resume that needed it must fail.
#[derive(Debug)]
pub(crate) enum BirthInstallError
{
    /// The target cannot be covered (dyld has not published pthread, or it is not arm64).
    Unsupported(String),
    /// The traps could not be written, or the loaded bytes do not match the file slice.
    Os(String),
}

/// One userspace instruction a new pthread executes before any application code.
#[derive(Debug, Clone)]
struct BirthSite
{
    address: u64,
    original: [u8; 4],
    armed: bool,
    /// The engine planted a software breakpoint on this instruction.
    client_breakpoint: bool,
    /// Newborns are held here. The dyld image notifier is not an entry.
    entry: bool,
}

/// What an engine write makes of one covered birth site, applied only after the store.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BirthSiteUpdate
{
    address: u64,
    original: [u8; 4],
    /// The covered word is the engine's own `brk`, planted for a client breakpoint.
    client_breakpoint: bool,
}

/// An engine write that covers armed birth traps, planned without side effects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BirthWrite
{
    /// The bytes to store. Armed traps stay in the target's memory.
    pub(crate) bytes: Vec<u8>,
    sites: Vec<BirthSiteUpdate>,
}

// ---- BirthPolicy ----
/// Traps and holds for threads created while the default action is `Suspend`.
#[derive(Debug, Default)]
pub(crate) struct BirthPolicy
{
    /// New threads that enter an armed site are held. A full continue clears this.
    active: bool,
    sites: Vec<BirthSite>,
    /// Newborns `thread_suspend`ed by the exception loop, one count each.
    /// The backend absorbs these into `suspended_threads` and resumes them once.
    pub(crate) suspended: Vec<thread_act_t>,
    /// Threads whose next hardware step only leaves a birth site. That stop is not
    /// reported: the trap is restored and the thread keeps running.
    step_off: Vec<thread_act_t>,
    /// Threads suspended so they cannot execute a birth site while its original
    /// instruction is temporarily restored. Released once the trap is armed again.
    frozen: Vec<thread_act_t>,
    /// Send rights taken for threads frozen from the exception loop, released on thaw.
    owned: Vec<thread_act_t>,
    /// Address of the one-shot executable-entry breakpoint.
    notifier_pc: Option<u64>,
    /// Threads that existed before this resume and were told to `Continue`. One of
    /// them at an entry is a reused workqueue thread, not a newborn.
    running: Vec<thread_act_t>,
    /// What every trap this policy planted replaced, removed ones included.
    planted: PlantedTraps,
}

impl BirthPolicy
{
    /// The instructions under the traps, for children forked with them.
    pub(crate) fn planted(&self) -> &PlantedTraps
    {
        &self.planted
    }

    pub(crate) fn is_active(&self) -> bool
    {
        self.active
    }

    /// A `brk` at an armed pthread entry that the engine did not also breakpoint.
    /// Hardware single-step uses different codes and is never reported as
    /// [`StopEvent::Breakpoint`].
    pub(crate) fn is_birth_breakpoint(&self, event: &StopEvent) -> bool
    {
        self.matching_entry(event, false)
    }

    /// A `brk` at an armed pthread entry where the engine also has a breakpoint.
    /// The newborn is still held, and the stop is reported.
    pub(crate) fn is_reported_birth(&self, event: &StopEvent) -> bool
    {
        self.matching_entry(event, true)
    }

    /// The executable entry breakpoint: dyld has mapped the images the program links.
    pub(crate) fn is_notifier(&self, event: &StopEvent) -> bool
    {
        let StopEvent::Breakpoint { pc, .. } = event else {
            return false;
        };
        self.notifier_pc == Some(pc.value())
    }

    /// Record the threads this resume lets `Continue`. They are never held at an entry.
    pub(crate) fn set_running(&mut self, threads: Vec<thread_act_t>)
    {
        self.running = threads;
    }

    /// `thread` was told to `Continue` and has entered an armed entry, as a reused
    /// workqueue thread does. Returns whether the engine also has a breakpoint there.
    pub(crate) fn running_thread_entry(&self, event: &StopEvent, thread: thread_act_t) -> Option<bool>
    {
        let StopEvent::Breakpoint { pc, .. } = event else {
            return None;
        };
        if !self.active || !self.running.contains(&thread) {
            return None;
        }
        self.sites
            .iter()
            .find(|site| site.entry && site.armed && site.address == pc.value())
            .map(|site| site.client_breakpoint)
    }

    /// Execute the entry instruction `thread` is stopped on without removing the trap.
    ///
    /// # Errors
    ///
    /// The entry is not the expected `stp`, or the thread or its stack cannot be updated.
    /// The original stack and register state is preserved. If the kernel also refuses
    /// a rollback, the error reports what could not be restored.
    pub(crate) fn emulate_entry(&self, task: mach_port_t, thread: thread_act_t) -> BackendResult<()>
    {
        let registers =
            crate::task::read_registers_for_port(ferros_core::types::Architecture::Arm64, thread).map_err(|error| {
                reword(backend_error(error), |message| {
                    format!("reading the registers of thread {thread} failed: {message}")
                })
            })?;
        let pc = registers.pc.value();
        let site = self
            .sites
            .iter()
            .find(|site| site.entry && site.address == pc)
            .ok_or_else(|| BackendError::InvalidState(format!("thread {thread} is not at a pthread entry")))?;
        if site.original != STP_XZR_XZR_PREDEC {
            return Err(BackendError::Unsupported(format!(
                "the pthread entry at {pc:#x} is {:02x?}, not the stp this backend emulates",
                site.original
            )));
        }
        emulate_entry_writes(task, thread, registers, |_| Ok(()))
    }

    /// Show the original instruction wherever `data`, read at `address`, covers an armed
    /// trap the engine did not plant itself.
    pub(crate) fn mask_read(&self, address: u64, data: &mut [u8])
    {
        for site in self.sites.iter().filter(|site| site.armed && !site.client_breakpoint) {
            if let Some((at, from, len)) = overlap(address, data.len(), site.address) {
                data[at..at + len].copy_from_slice(&site.original[from..from + len]);
            }
        }
    }

    /// Plan an engine write of `data` at `address` that covers an armed trap, without
    /// changing any site.
    ///
    /// The covered bytes become the instruction that trap stands for: a `brk` marks an
    /// engine breakpoint, anything else is the new original. The plan holds the bytes to
    /// write instead, with every armed trap kept, and the site updates that
    /// [`commit_engine_write`](Self::commit_engine_write) applies once those bytes are
    /// stored. `None` when no trap is covered.
    pub(crate) fn plan_engine_write(&self, address: u64, data: &[u8]) -> Option<BirthWrite>
    {
        let mut planned: Option<BirthWrite> = None;
        for site in self.sites.iter().filter(|site| site.armed) {
            let Some((at, from, len)) = overlap(address, data.len(), site.address) else {
                continue;
            };
            let mut word = if site.client_breakpoint { BRK } else { site.original };
            word[from..from + len].copy_from_slice(&data[at..at + len]);
            let update = if word == BRK {
                BirthSiteUpdate {
                    address: site.address,
                    original: site.original,
                    client_breakpoint: true,
                }
            } else {
                BirthSiteUpdate {
                    address: site.address,
                    original: word,
                    client_breakpoint: false,
                }
            };
            let write = planned.get_or_insert_with(|| BirthWrite {
                bytes: data.to_vec(),
                sites: Vec::new(),
            });
            write.bytes[at..at + len].copy_from_slice(&BRK[from..from + len]);
            write.sites.push(update);
        }
        planned
    }

    /// Record the site updates of `write` once its bytes are in the target.
    ///
    /// Call only after the store of [`BirthWrite::bytes`] succeeded, under the same lock
    /// the plan was made under, so no site changed in between.
    pub(crate) fn commit_engine_write(&mut self, write: BirthWrite)
    {
        for update in write.sites {
            if let Some(site) = self
                .sites
                .iter_mut()
                .find(|site| site.armed && site.address == update.address)
            {
                site.original = update.original;
                site.client_breakpoint = update.client_breakpoint;
            }
        }
    }

    fn matching_entry(&self, event: &StopEvent, client_breakpoint: bool) -> bool
    {
        let StopEvent::Breakpoint { pc, .. } = event else {
            return false;
        };
        self.active
            && self.sites.iter().any(|site| {
                site.entry && site.armed && site.client_breakpoint == client_breakpoint && site.address == pc.value()
            })
    }

    pub(crate) fn armed_addresses(&self) -> Vec<u64>
    {
        self.sites
            .iter()
            .filter(|site| site.entry && site.armed)
            .map(|site| site.address)
            .collect()
    }

    pub(crate) fn is_step_off(&self, event: &StopEvent) -> bool
    {
        let StopEvent::SingleStep { thread } = event else {
            return false;
        };
        self.step_off.iter().any(|port| u64::from(*port) == thread.raw())
    }

    pub(crate) fn hold(&mut self, thread: thread_act_t)
    {
        if !self.suspended.contains(&thread) {
            self.suspended.push(thread);
        }
    }

    pub(crate) fn note_step_off(&mut self, thread: thread_act_t)
    {
        if !self.step_off.contains(&thread) {
            self.step_off.push(thread);
        }
    }

    pub(crate) fn take_step_off(&mut self, thread: thread_act_t) -> bool
    {
        let before = self.step_off.len();
        self.step_off.retain(|port| *port != thread);
        self.step_off.len() != before
    }

    pub(crate) fn step_off_threads(&self) -> Vec<thread_act_t>
    {
        self.step_off.clone()
    }

    pub(crate) fn clear_step_offs(&mut self) -> Vec<thread_act_t>
    {
        std::mem::take(&mut self.step_off)
    }

    pub(crate) fn freeze(&mut self, thread: thread_act_t)
    {
        if !self.frozen.contains(&thread) {
            self.frozen.push(thread);
        }
    }

    pub(crate) fn take_frozen(&mut self) -> Vec<thread_act_t>
    {
        std::mem::take(&mut self.frozen)
    }

    pub(crate) fn take_owned(&mut self, resumed: &[thread_act_t]) -> Vec<thread_act_t>
    {
        let mut dropped = Vec::new();
        self.owned.retain(|port| {
            if resumed.contains(port) {
                dropped.push(*port);
                false
            } else {
                true
            }
        });
        dropped
    }

    /// The thread rights this policy owns, for a task that is gone.
    pub(crate) fn into_rights(self) -> impl Iterator<Item = thread_act_t>
    {
        self.suspended.into_iter().chain(self.owned)
    }

    /// Install traps when they are not already armed.
    ///
    /// `require_cover` is set when some thread will `Continue`. A one-instruction
    /// step may resume before dyld is locatable; a continue may not.
    pub(crate) fn arm(&mut self, task: mach_port_t, pid: ProcessId, require_cover: bool) -> Result<(), BirthInstallError>
    {
        if !self.sites.iter().any(|site| site.entry) {
            self.sites.extend(resolve_sites(task, pid)?);
        }
        if self.sites.iter().any(|site| site.entry) {
            self.retire_notifier(task).map_err(BirthInstallError::Os)?;
            self.patch_unarmed(task)?;
            self.active = true;
            return Ok(());
        }
        if !self.sites.iter().any(|site| !site.entry)
            && let Some(bridge) = resolve_main_entry(task, pid)?
        {
            self.notifier_pc = Some(bridge.address);
            self.sites.push(bridge);
        }
        if self.sites.iter().any(|site| !site.entry) {
            self.patch_unarmed_bridge(task)?;
            self.active = true;
            return Ok(());
        }
        if require_cover {
            return Err(BirthInstallError::Unsupported(
                "libsystem_pthread is not loaded and the executable entry is unavailable; new threads cannot be suspended"
                    .into(),
            ));
        }
        self.active = false;
        Ok(())
    }

    /// Arm pthread entries if dyld has published them, and drop the notifier.
    ///
    /// Called at the executable entry, where dyld's image list is the only source: the
    /// registers hold `main`'s arguments, not a dyld notification.
    ///
    /// Returns whether entries are now armed.
    pub(crate) fn install_entries(&mut self, task: mach_port_t, pid: ProcessId) -> Result<bool, BirthInstallError>
    {
        if !self.sites.iter().any(|site| site.entry) {
            self.sites.extend(resolve_sites(task, pid)?);
        }
        if !self.sites.iter().any(|site| site.entry) {
            return Ok(false);
        }
        self.retire_notifier(task).map_err(BirthInstallError::Os)?;
        self.patch_unarmed(task)?;
        self.active = true;
        Ok(true)
    }

    fn patch_unarmed(&mut self, task: mach_port_t) -> Result<(), BirthInstallError>
    {
        let mut newly_armed: Vec<usize> = Vec::new();
        for index in 0..self.sites.len() {
            if self.sites[index].armed || !self.sites[index].entry {
                continue;
            }
            // The engine may have planted or removed a breakpoint here while the trap
            // was out. What is in memory now is what the entry holds.
            let live = match read_word(task, self.sites[index].address) {
                Ok(live) => live,
                Err(err) => {
                    self.restore_newly_armed(task, &newly_armed);
                    return Err(BirthInstallError::Os(err));
                }
            };
            if live == BRK {
                self.sites[index].client_breakpoint = true;
            } else {
                self.sites[index].client_breakpoint = false;
                self.sites[index].original = live;
            }
            self.planted.note(self.sites[index].address, live);
            if let Err(err) = patch(task, self.sites[index].address, &BRK) {
                self.restore_newly_armed(task, &newly_armed);
                return Err(BirthInstallError::Os(err));
            }
            self.sites[index].armed = true;
            newly_armed.push(index);
        }
        Ok(())
    }

    fn restore_newly_armed(&mut self, task: mach_port_t, newly_armed: &[usize])
    {
        for &armed in newly_armed {
            let site = &self.sites[armed];
            let bytes = if site.client_breakpoint { BRK } else { site.original };
            if patch(task, site.address, &bytes).is_ok() {
                self.sites[armed].armed = false;
            }
        }
    }

    /// Whether the engine has its own breakpoint on the executable entry trap.
    pub(crate) fn notifier_is_engine_breakpoint(&self) -> bool
    {
        self.sites.iter().any(|site| !site.entry && site.client_breakpoint)
    }

    /// Remove the executable entry trap, leaving an engine breakpoint there in place.
    fn retire_notifier(&mut self, task: mach_port_t) -> Result<(), String>
    {
        if let Some(index) = self.sites.iter().position(|site| !site.entry) {
            let site = &self.sites[index];
            if site.armed && !site.client_breakpoint {
                patch(task, site.address, &site.original)?;
            }
            self.sites.remove(index);
        }
        self.notifier_pc = None;
        Ok(())
    }

    fn patch_unarmed_bridge(&mut self, task: mach_port_t) -> Result<(), BirthInstallError>
    {
        for index in 0..self.sites.len() {
            if self.sites[index].entry || self.sites[index].armed {
                continue;
            }
            self.planted.note(self.sites[index].address, self.sites[index].original);
            patch(task, self.sites[index].address, &BRK).map_err(BirthInstallError::Os)?;
            self.sites[index].armed = true;
        }
        Ok(())
    }

    /// Put every original pthread instruction back. A later suspend resume may arm again.
    ///
    /// An entry the engine has a breakpoint on keeps its `brk`: that trap is the engine's.
    /// The executable entry trap is removed too, so it cannot arm entries later.
    pub(crate) fn disarm(&mut self, task: mach_port_t) -> Result<(), String>
    {
        self.active = false;
        self.running.clear();
        let mut failure = self.retire_notifier(task).err();
        for site in &mut self.sites {
            if !site.armed || !site.entry {
                continue;
            }
            if site.client_breakpoint {
                site.armed = false;
                continue;
            }
            match patch(task, site.address, &site.original) {
                Ok(()) => site.armed = false,
                Err(err) => {
                    failure.get_or_insert(err);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }

    pub(crate) fn disarm_address(&mut self, task: mach_port_t, address: u64) -> Result<(), String>
    {
        let Some(index) = self.sites.iter().position(|site| site.address == address) else {
            return Ok(());
        };
        let original = self.sites[index].original;
        patch(task, address, &original)?;
        self.sites[index].armed = false;
        Ok(())
    }

    /// Write `brk` back onto sites nobody still has to execute.
    ///
    /// # Errors
    ///
    /// Returns the first failed write. Later sites are still attempted.
    pub(crate) fn rearm_except(&mut self, task: mach_port_t, occupied: &[u64]) -> Result<(), String>
    {
        if !self.active {
            return Ok(());
        }
        let mut failure = None;
        for site in &mut self.sites {
            if site.armed || occupied.contains(&site.address) {
                continue;
            }
            match patch(task, site.address, &BRK) {
                Ok(()) => site.armed = true,
                Err(err) => {
                    failure.get_or_insert(err);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }

    pub(crate) fn rearm_all(&mut self, task: mach_port_t)
    {
        if let Err(err) = self.rearm_except(task, &[]) {
            tracing::error!("failed to restore the new-thread trap: {err}");
        }
    }
}

// ---- Patches and entry emulation ----
fn patch(task: mach_port_t, address: u64, bytes: &[u8; 4]) -> Result<(), String>
{
    write_memory_all_or_nothing(task, Address::from(address), bytes).map_err(|err| err.to_string())
}

/// Where a read or write of `len` bytes at `address` covers the 4-byte trap at `site`:
/// (offset in the access, offset in the trap, length).
fn overlap(address: u64, len: usize, site: u64) -> Option<(usize, usize, usize)>
{
    let end = address.checked_add(len as u64)?;
    let site_end = site.checked_add(BRK.len() as u64)?;
    let start = address.max(site);
    let stop = end.min(site_end);
    if start >= stop {
        return None;
    }
    let at = usize::try_from(start - address).ok()?;
    let from = usize::try_from(start - site).ok()?;
    let len = usize::try_from(stop - start).ok()?;
    Some((at, from, len))
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn emulate_entry_writes(
    task: mach_port_t,
    thread: thread_act_t,
    registers: Registers,
    mut check: impl FnMut(BirthEntryWrite) -> ferros_core::Result<()>,
) -> BackendResult<()>
{
    use crate::registers::arm64::{write_arm64_gpr_state, write_arm64_neon_state};

    let sp = registers
        .sp
        .value()
        .checked_sub(16)
        .map(Address::from)
        .ok_or_else(|| BackendError::InvalidState(format!("thread {thread} has no room on its stack")))?;
    let mut original_frame = [0; 16];
    read_memory_into(task, sp, &mut original_frame).map_err(|error| {
        reword(backend_error(error), |message| {
            format!("reading the entry frame of thread {thread} failed: {message}")
        })
    })?;

    let mut updated = registers.clone();
    updated.sp = sp;
    updated.pc = Address::from(registers.pc.value() + 4);

    // The entry stores to a writable stack, so neither the write nor its rollback
    // should change page protection.
    let write_frame = |task, address, bytes: &[u8]| write_memory(task, address, bytes).map(|_| ());
    let result = (|| {
        write_frame(task, sp, &[0; 16])?;
        // Like a failed cache flush, this fault is reported after the bytes changed.
        check(BirthEntryWrite::Stack)?;
        check(BirthEntryWrite::GeneralRegisters)?;
        write_arm64_gpr_state(thread, &updated)?;

        // A rejected Mach register write leaves that flavor unchanged. Restore the
        // GPRs independently if updating NEON fails after the GPR update succeeded.
        let Err(error) = check(BirthEntryWrite::NeonRegisters).and_then(|()| write_arm64_neon_state(thread, &updated))
        else {
            return Ok(());
        };
        match check(BirthEntryWrite::RestoreGeneralRegisters).and_then(|()| write_arm64_gpr_state(thread, &registers)) {
            Ok(()) => Err(error),
            Err(rollback) => Err(reword(backend_error(error), |message| {
                format!("{message}; restoring the original general registers of thread {thread} also failed ({rollback})")
            })
            .into()),
        }
    })();

    result.map_err(|error| {
        let error = restore_failed_write(task, sp, &original_frame, error, write_frame);
        reword(backend_error(error), |message| {
            format!("emulating the entry of thread {thread} failed: {message}")
        })
    })
}

#[cfg(not(target_arch = "aarch64"))]
fn emulate_entry_writes(
    _task: mach_port_t,
    thread: thread_act_t,
    _registers: Registers,
    _check: impl FnMut(BirthEntryWrite) -> ferros_core::Result<()>,
) -> BackendResult<()>
{
    Err(BackendError::Unsupported(format!(
        "arm64 thread {thread} cannot be updated by this build"
    )))
}
