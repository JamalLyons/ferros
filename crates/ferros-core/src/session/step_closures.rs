//! Closure traps for `step_into`: private traps on the closures defined in the function a
//! step starts in, armed while the step runs over a call it does not enter (issue #875).
//!
//! The step filter runs a standard-library call to its return, and with it any user
//! closure that call invokes (`values.iter().map(|value| value + 1).sum()`). A trap after
//! the prologue of each closure of the starting function catches the stepping thread
//! entering one of them during that call: the step ends there instead. A call that invokes
//! none returns to its trap as before. Known limit: only closures are trapped. A named
//! function passed as a callback (`map(add_one)`), or a closure defined in another
//! function, still runs with the call.

use super::Session;
use super::exits::SiteOwner;
use crate::breakpoints::BreakpointId;
use crate::error::Result;
use crate::types::Address;

/// One armed closure trap.
struct Trap
{
    address: Address,
    id: BreakpointId,
    owner: SiteOwner,
}

/// The closure traps of one `step_into`.
#[derive(Default)]
pub(super) struct ClosureTraps
{
    /// Post-prologue addresses of the starting function's closures, found when the step
    /// first runs over a call.
    entries: Option<Vec<Address>>,
    traps: Vec<Trap>,
    /// A restore failed; the remaining traps are retried.
    cleanup_pending: bool,
}

impl ClosureTraps
{
    /// Whether `id` is one of these private traps whose restore failed.
    pub(super) fn cleanup_pending_at(&self, id: BreakpointId) -> bool
    {
        self.cleanup_pending
            && self
                .traps
                .iter()
                .any(|trap| trap.id == id && !matches!(trap.owner, SiteOwner::User))
    }

    pub(super) fn claim_site(&mut self, id: BreakpointId)
    {
        for trap in self.traps.iter_mut().filter(|trap| trap.id == id) {
            trap.owner = SiteOwner::User;
        }
    }

    /// Whether `address` is one of these private traps (not a user breakpoint's site).
    pub(super) fn private_trap_at(&self, address: Address) -> bool
    {
        !self.cleanup_pending
            && self
                .traps
                .iter()
                .any(|trap| trap.address == address && !matches!(trap.owner, SiteOwner::User))
    }

    /// Whether `address` is an armed trap, and whether a user breakpoint owns its site.
    pub(super) fn armed_at(&self, address: Address) -> Option<bool>
    {
        if self.cleanup_pending {
            return None;
        }
        self.traps
            .iter()
            .find(|trap| trap.address == address)
            .map(|trap| matches!(trap.owner, SiteOwner::User))
    }
}

impl Session
{
    /// Trap the closures of the function holding `origin` (the pc the step started at).
    /// On an error the traps already armed are in `traps`, for the caller to release.
    pub(super) fn arm_closure_traps(&mut self, traps: &mut ClosureTraps, origin: Address) -> Result<()>
    {
        if traps.cleanup_pending {
            return Ok(());
        }
        let entries = traps.entries.get_or_insert_with(|| self.closure_entries(origin)).clone();
        for address in entries {
            if traps.traps.iter().any(|trap| trap.address == address) {
                continue;
            }
            let (id, owner) = self.take_site(address)?;
            traps.traps.push(Trap { address, id, owner });
        }
        Ok(())
    }

    /// Trap `address` as one of `traps`, unless it already is.
    pub(super) fn arm_closure_trap_at(&mut self, traps: &mut ClosureTraps, address: Address) -> Result<()>
    {
        if traps.cleanup_pending || traps.traps.iter().any(|trap| trap.address == address) {
            return Ok(());
        }
        let (id, owner) = self.take_site(address)?;
        traps.traps.push(Trap { address, id, owner });
        Ok(())
    }

    /// Attempt every trap's restore, keeping failed ones for retry and returning the first
    /// error.
    pub(super) fn release_closure_traps(&mut self, traps: &mut ClosureTraps) -> Result<()>
    {
        let mut result = Ok(());
        traps.traps.retain(|trap| {
            let Err(error) = self.release_site(trap.id, &trap.owner) else {
                return false;
            };
            if result.is_ok() {
                result = Err(error);
            }
            true
        });
        traps.cleanup_pending = !traps.traps.is_empty();
        result
    }

    /// Post-prologue addresses of the closures defined in the function holding `pc`:
    /// functions whose path is that function's path followed by a `{`-segment
    /// (`{{closure}}`, `{closure#0}`), nested closures included. Empty when the function
    /// has no path or its image no debug info.
    fn closure_entries(&self, pc: Address) -> Vec<Address>
    {
        let Some(image) = self.symbols.image_for_address(pc) else {
            return Vec::new();
        };
        let Some(function) = image.function_containing(pc).ok().flatten() else {
            return Vec::new();
        };
        if function.path.is_empty() {
            return Vec::new();
        }
        let prefix = format!("{}::{{", function.path);
        let Ok(index) = image.function_index() else {
            return Vec::new();
        };
        let mut entries: Vec<Address> = index
            .named()
            .filter(|(_, path, _)| path.starts_with(&prefix))
            .filter_map(|(_, _, entry)| image.runtime_address(entry))
            .filter_map(|entry| image.function_containing(entry).ok().flatten())
            .map(|closure| closure.after_prologue)
            .collect();
        entries.sort_unstable();
        entries.dedup();
        tracing::debug!(function = %function.name, closures = entries.len(), "closure traps for step");
        entries
    }
}
