//! Dynamic image-load notifications and pending breakpoint re-resolution.
//!
//! When a [`Session`] has pending logical breakpoints (for example, a breakpoint set
//! before launch on a function in a shared library loaded later), it asks the backend for
//! its [`ImageLoadNotifier`] and arms a single internal software trap there. When the
//! dynamic loader hits that trap, [`Session::wait`] refreshes the image list, tries to
//! resolve every pending logical breakpoint, queues each newly resolved breakpoint for
//! [`Session::take_breakpoint_changes`], disarms the trap once no pending breakpoints
//! remain, and resumes silently.
//!
//! `catch err` needs the same trap for as long as it is on, to cover libraries loaded later
//! (see `error_returns`). Without either, no trap is armed and programs pay no extra stops.

use super::exits::SiteOwner;
use super::{LogicalBreakpoint, Session, SessionState};
use crate::backend::ImageLoadNotifier;
use crate::breakpoints::{BreakpointId, BreakpointKind};
use crate::error::Result;
use crate::types::{Address, ThreadId};

/// An armed internal trap on the dynamic loader's image-load notifier (or bootstrap site).
pub(super) struct ImageLoadHook
{
    notifier: ImageLoadNotifier,
    id: BreakpointId,
    owner: SiteOwner,
}

impl ImageLoadHook
{
    pub(super) fn address(&self) -> Address
    {
        self.notifier.address()
    }

    pub(super) fn claim_site(&mut self, id: BreakpointId)
    {
        if self.id == id {
            self.owner = SiteOwner::User;
        }
    }

    /// A user logical breakpoint sharing `address` was deleted or disabled while the
    /// image-load hook stays armed: keep the trap armed and record the remaining owner.
    pub(super) fn demote_owner(&mut self, address: Address, shared_disabled: bool)
    {
        if self.address() == address && matches!(self.owner, SiteOwner::User | SiteOwner::Disabled) {
            self.owner = if shared_disabled {
                SiteOwner::Disabled
            } else {
                SiteOwner::Private
            };
        }
    }
}

impl Session
{
    /// Pending logical breakpoints that resolved since the last call, in id order. After the
    /// process replaced its program ([`StopEvent::Exec`](crate::StopEvent::Exec)), every
    /// logical breakpoint, as it stands in the new one.
    ///
    /// Image-load resolution happens while the program keeps running, so a front end takes
    /// these while it waits, alongside [`Session::take_logpoint_messages`].
    pub fn take_breakpoint_changes(&mut self) -> Vec<LogicalBreakpoint>
    {
        std::mem::take(&mut self.breakpoint_changes)
    }

    /// Whether any logical breakpoint is currently pending.
    pub(super) fn has_pending_breakpoints(&self) -> bool
    {
        self.logical.iter().any(|breakpoint| breakpoint.pending.is_some())
    }

    /// Whether `address` is currently armed as an internal image-load trap.
    pub(super) fn is_image_load_trap(&self, address: Address) -> bool
    {
        self.image_load_hook.as_ref().is_some_and(|hook| hook.address() == address)
    }

    fn image_load_trap_enabled_at(&self, address: Address) -> bool
    {
        self.is_image_load_trap(address)
            && self
                .breakpoints
                .id_for_kind(address, BreakpointKind::Software)
                .and_then(|id| self.breakpoints.get(id))
                .is_some_and(|entry| entry.info.enabled)
    }

    /// Best-effort sync of the image-load notifier trap with whether any logical
    /// breakpoint is pending, or `catch err` is on.
    pub(super) fn sync_image_load_hook(&mut self)
    {
        self.sync_image_load_hook_with(true);
    }

    fn sync_image_load_hook_with(&mut self, allow_bootstrap: bool)
    {
        if self.state != SessionState::Stopped {
            return;
        }
        if !self.has_pending_breakpoints() && !self.errors_need_image_loads() {
            if let Err(error) = self.disarm_image_load_hook() {
                tracing::debug!("could not disarm image-load hook: {error}");
            }
            return;
        }
        if let Err(error) = self.arm_image_load_hook(allow_bootstrap) {
            tracing::debug!("could not arm image-load hook: {error}");
        }
    }

    fn arm_image_load_hook(&mut self, allow_bootstrap: bool) -> Result<()>
    {
        let Some(notifier) = self.backend.image_load_notifier()? else {
            return self.disarm_image_load_hook();
        };
        if !allow_bootstrap && matches!(notifier, ImageLoadNotifier::Bootstrap(_)) {
            return self.disarm_image_load_hook();
        }
        let target_address = notifier.address();
        if let Some(hook) = &mut self.image_load_hook {
            if hook.notifier == notifier {
                let id = hook.id;
                match self.breakpoints.get(id) {
                    Some(entry) if entry.info.enabled => return Ok(()),
                    Some(_) => {
                        self.enable_address_breakpoint(id)?;
                        let has_enabled_logical = self.breakpoint_at(target_address).is_some();
                        let has_any_logical = self.logical.iter().any(|bp| bp.site_at(target_address).is_some());
                        if let Some(hook) = &mut self.image_load_hook {
                            if has_enabled_logical {
                                hook.owner = SiteOwner::User;
                            } else if has_any_logical || !matches!(hook.owner, SiteOwner::Private) {
                                hook.owner = SiteOwner::Disabled;
                            }
                        }
                        return Ok(());
                    }
                    None => {
                        let (new_id, new_owner) = self.take_site(target_address)?;
                        if let Some(hook) = &mut self.image_load_hook {
                            hook.id = new_id;
                            hook.owner = new_owner;
                        }
                        return Ok(());
                    }
                }
            }
            self.disarm_image_load_hook()?;
        }
        let (id, owner) = self.take_site(target_address)?;
        self.image_load_hook = Some(ImageLoadHook { notifier, id, owner });
        Ok(())
    }

    fn disarm_image_load_hook(&mut self) -> Result<()>
    {
        let Some(hook) = self.image_load_hook.take() else {
            return Ok(());
        };
        if let Err(error) = self.release_site(hook.id, &hook.owner) {
            self.image_load_hook = Some(hook);
            return Err(error);
        }
        Ok(())
    }

    /// Try to resolve every currently pending logical breakpoint against the current
    /// loaded image list, queuing each newly resolved breakpoint in `breakpoint_changes`. One
    /// that stays pending gets the reason that holds now, without being queued.
    fn resolve_pending_breakpoints(&mut self)
    {
        for index in 0..self.logical.len() {
            if self.logical[index].pending.is_none() {
                continue;
            }
            let location = self.logical[index].location.clone();
            let resolved = self.resolve_location(&location).and_then(|sites| {
                if self.logical[index].enabled {
                    self.arm_sites(self.logical[index].hardware, &sites)?;
                }
                Ok(sites)
            });
            match resolved {
                Ok(sites) => {
                    let breakpoint = &mut self.logical[index];
                    breakpoint.sites = sites;
                    breakpoint.pending = None;
                    let snapshot = breakpoint.clone();
                    self.breakpoint_changes.push(snapshot);
                }
                // The reason follows the images: a library that has the file but not the line,
                // or a hardware breakpoint that does not fit the slots, says so.
                Err(error) => {
                    let reason = self.pending_until_load(&error).unwrap_or_else(|| error.to_string());
                    self.logical[index].pending = Some(reason);
                }
            }
        }
    }

    /// Handle a breakpoint stop of `thread` at `address` (already mapped with
    /// `Arch::pc_after_trap`) if it hit the internal image-load hook.
    ///
    /// Returns `true` when the stop was purely the internal image-load hook and should be
    /// swallowed (execution resumes silently). Returns `false` if `address` is not the
    /// image-load hook, or if an enabled user logical breakpoint or panic trap also sits
    /// at `address` (after still refreshing images and resolving pending breakpoints).
    pub(super) fn swallow_image_load_hit(&mut self, thread: ThreadId, address: Address) -> bool
    {
        if !self.image_load_trap_enabled_at(address) {
            return false;
        }
        let Some(notifier) = self.image_load_hook.as_ref().map(|hook| hook.notifier) else {
            return false;
        };
        self.with_stopped_process(|session| match notifier {
            ImageLoadNotifier::Bootstrap(_) => {
                if session.load_images().is_ok() {
                    session.resolve_pending_breakpoints();
                    session.sync_panic_hooks();
                    session.sync_error_sites();
                }
                // Bootstrap is one-shot: retire it and switch to the persistent notifier
                // if pending breakpoints remain.
                if let Err(error) = session.disarm_image_load_hook() {
                    tracing::debug!("could not disarm bootstrap image-load hook: {error}");
                }
                session.sync_image_load_hook_with(false);
            }
            ImageLoadNotifier::Notifier(_) => {
                let is_load = session
                    .backend
                    .read_registers(thread)
                    .map_or(true, |registers| session.runtime.is_image_load_event(&registers));
                if is_load && session.load_images().is_ok() {
                    session.resolve_pending_breakpoints();
                    session.sync_panic_hooks();
                    session.sync_error_sites();
                    session.sync_image_load_hook_with(false);
                }
            }
        });
        // If a user breakpoint or panic trap shares this address, let the caller handle it.
        !(self.breakpoint_at(address).is_some() || self.panic_trap_enabled_at(address))
    }
}
