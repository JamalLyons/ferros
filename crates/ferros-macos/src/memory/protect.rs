//! [`MemoryProtectionGuard`] and the `mach_vm_protect` helpers under it.

use ferros_core::BackendError;
use ferros_core::error::{DebuggerError, Result};
use ferros_core::types::Address;
use libc::{c_int, mach_port_t, vm_map_t};
use mach2::kern_return::KERN_SUCCESS;
use mach2::vm::mach_vm_protect;
use mach2::vm_types::{mach_vm_address_t, mach_vm_size_t};

#[cfg(any(test, feature = "test-util"))]
use super::regions::ensure_range;
use super::regions::{RegionInfo, protection_to_permissions};
use super::{SYSTEM_PAGE_SIZE, page_align_down, range_end, with_context};
use crate::error::mach_failure;

/// `VM_PROT_COPY` from `<mach/vm_prot.h>` (not exported by the `libc` crate): make a
/// private copy of the pages so that protection beyond the maximum can be set.
const VM_PROT_COPY: c_int = 0x10;

/// Guard that temporarily changes the protection of a memory range and restores it on drop.
///
/// This RAII guard uses `mach_vm_protect()` to temporarily change memory protection
/// (e.g., make read-only memory writable) and automatically restores the original
/// protection when dropped.
///
/// ## Use Cases
///
/// - Installing software breakpoints (need to write INT3/BRK to code segments)
/// - Temporarily making memory writable for patching
///
/// ## Safety
///
/// The guard ensures memory protection is restored even if an error occurs,
/// preventing memory corruption or security issues.
///
/// See: [mach_vm_protect(3) man page](https://developer.apple.com/documentation/kernel/1402149-mach_vm_protect/)
pub struct MemoryProtectionGuard
{
    task: mach_port_t,
    addr: mach_vm_address_t,
    len: mach_vm_size_t,
    original: c_int,
    active: bool,
}

impl std::fmt::Debug for MemoryProtectionGuard
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("MemoryProtectionGuard")
            .field("task", &self.task)
            .field("addr", &format_args!("{:#x}", self.addr))
            .field("len", &self.len)
            .field("original", &self.original)
            .field("active", &self.active)
            .finish()
    }
}

impl MemoryProtectionGuard
{
    fn inactive(task: mach_port_t) -> Self
    {
        Self {
            task,
            addr: 0,
            len: 0,
            original: 0,
            active: false,
        }
    }

    /// Make the specified range writable until the guard is dropped.
    ///
    /// Sets protection to `VM_PROT_READ | VM_PROT_WRITE` when the region's maximum
    /// protection allows writes (the range is not executable until the guard restores
    /// the original protection). Otherwise (code pages, whose maximum
    /// protection is `r-x`) it requests `VM_PROT_READ | VM_PROT_WRITE | VM_PROT_COPY`:
    /// the kernel gives the target a private copy-on-write copy of the page that may be
    /// written, as debuggers do to plant breakpoints. Dropping the guard restores the
    /// original protection.
    ///
    /// See: [mach_vm_protect(3) man page](https://developer.apple.com/documentation/kernel/1402149-mach_vm_protect/)
    #[cfg(any(test, feature = "test-util"))]
    pub fn make_writable(task: mach_port_t, addr: Address, len: usize) -> Result<Self>
    {
        if len == 0 {
            return Ok(Self::inactive(task));
        }
        let region = ensure_range(task, addr, len)?;
        Self::make_writable_for_region(task, addr, len, &region)
    }

    /// Make a range already validated by `ensure_range` writable until the guard is dropped.
    pub(super) fn make_writable_for_region(task: mach_port_t, addr: Address, len: usize, region: &RegionInfo)
    -> Result<Self>
    {
        if len == 0 {
            return Ok(Self::inactive(task));
        }
        let max_allows_write = (region.max_protection & libc::VM_PROT_WRITE as u32) != 0;
        let protection = if max_allows_write {
            libc::VM_PROT_READ | libc::VM_PROT_WRITE
        } else {
            libc::VM_PROT_READ | libc::VM_PROT_WRITE | VM_PROT_COPY
        };
        Self::with_protection_for_region(task, addr, len, region, protection)
    }

    /// Apply an arbitrary protection mask for the lifetime of the guard.
    ///
    /// Allows setting custom protection flags (e.g., `VM_PROT_READ | VM_PROT_EXECUTE`).
    /// Write access beyond the region's maximum protection is only possible together
    /// with `VM_PROT_COPY`.
    ///
    /// See: [mach_vm_protect(3) man page](https://developer.apple.com/documentation/kernel/1402149-mach_vm_protect/)
    #[cfg(any(test, feature = "test-util"))]
    pub fn with_protection(task: mach_port_t, addr: Address, len: usize, protection: c_int) -> Result<Self>
    {
        if len == 0 {
            return Ok(Self::inactive(task));
        }
        let region = ensure_range(task, addr, len)?;
        Self::with_protection_for_region(task, addr, len, &region, protection)
    }

    /// Apply `protection` to a range already validated by `ensure_range`.
    pub(super) fn with_protection_for_region(
        task: mach_port_t,
        addr: Address,
        len: usize,
        region: &RegionInfo,
        protection: c_int,
    ) -> Result<Self>
    {
        if len == 0 {
            return Ok(Self::inactive(task));
        }

        let (aligned_addr, aligned_len) = aligned_range(addr, len)?;
        let original = region.protection as c_int;

        // Check if the requested protection is allowed by the region's maximum protection
        let requested_write = (protection & libc::VM_PROT_WRITE) != 0;
        let max_allows_write = (region.max_protection & libc::VM_PROT_WRITE as u32) != 0;

        let copy_on_write = (protection & VM_PROT_COPY) != 0;

        if requested_write && !max_allows_write && !copy_on_write {
            return Err(DebuggerError::from(BackendError::PermissionDenied(format!(
                "Cannot make memory writable at 0x{:016x}: region maximum protection (0x{:x}) does not allow writes. \
                 Maximum protection cannot be changed. Consider using hardware breakpoints instead.",
                addr.value(),
                region.max_protection
            ))));
        }

        change_protection(task, aligned_addr, aligned_len, protection)?;

        Ok(Self {
            task,
            addr: aligned_addr,
            len: aligned_len,
            original,
            active: true,
        })
    }

    #[cfg(any(test, feature = "test-util"))]
    /// Put back the original protection, reporting a failure.
    ///
    /// A refused change is retried once. Dropping the guard also restores the
    /// protection, but can only log a failure; call this wherever the outcome matters,
    /// as after writing code (issue #139).
    pub fn restore(self) -> Result<()>
    {
        self.restore_with(change_protection)
    }

    pub(super) fn restore_with(
        mut self,
        mut protect: impl FnMut(mach_port_t, mach_vm_address_t, mach_vm_size_t, c_int) -> Result<()>,
    ) -> Result<()>
    {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        let Err(first) = protect(self.task, self.addr, self.len, self.original) else {
            return Ok(());
        };
        tracing::debug!(
            "restoring the protection of 0x{:016x}+{} failed ({first}); retrying once",
            self.addr,
            self.len
        );
        protect(self.task, self.addr, self.len, self.original).map_err(|error| self.restore_error(error))
    }

    fn restore_error(&self, error: DebuggerError) -> DebuggerError
    {
        with_context(error, |message| {
            format!(
                "the protection of 0x{:016x}+{} could not be restored to {} ({message}), so the range is left writable",
                self.addr,
                self.len,
                protection_label(self.original)
            )
        })
    }
}

impl Drop for MemoryProtectionGuard
{
    fn drop(&mut self)
    {
        if self.active
            && let Err(error) = change_protection(self.task, self.addr, self.len, self.original)
        {
            tracing::warn!("{}", self.restore_error(error));
        }
    }
}

/// `protection` as `rwx` flags, with `-` for a missing one.
pub(super) fn protection_label(protection: c_int) -> String
{
    protection_to_permissions(protection).to_string()
}

pub(super) fn change_protection(
    task: mach_port_t,
    addr: mach_vm_address_t,
    len: mach_vm_size_t,
    protection: c_int,
) -> Result<()>
{
    // SAFETY: `mach_vm_protect` is a Mach kernel call with no pointer arguments; it
    // validates `task`, `addr`, `len`, and `protection` and returns a `kern_return_t`.
    unsafe {
        // On macOS, we can only set current protection to what the maximum allows.
        // We don't try to change maximum protection (set_maximum=1) because:
        // 1. Maximum protection is set by the kernel and typically can't be changed
        // 2. Code segments often have max_protection = READ|EXECUTE (no write)
        // 3. If max doesn't allow writes, we can't make it writable

        // Just set current protection (set_maximum=0)
        // This will fail if the requested protection exceeds the maximum, which is expected
        let result = mach_vm_protect(task as vm_map_t, addr, len, 0, protection);
        if result != KERN_SUCCESS {
            return Err(mach_failure(
                format_args!(
                    "mach_vm_protect of 0x{addr:016x}+{len} to {} (requested protection may exceed region maximum)",
                    protection_label(protection)
                ),
                result,
            )
            .into());
        }
    }

    Ok(())
}

pub(super) fn aligned_range(addr: Address, len: usize) -> Result<(mach_vm_address_t, mach_vm_size_t)>
{
    let page_size = *SYSTEM_PAGE_SIZE;
    let page_size_u64 = page_size as u64;
    let start = addr.value();
    let end = range_end(addr, len)?;
    let aligned_start = page_align_down(start, page_size);
    let aligned_end = end
        .checked_add(page_size_u64 - 1)
        .map(|value| page_align_down(value, page_size))
        .ok_or_else(|| {
            DebuggerError::from(BackendError::NotFound(format!(
                "page-aligned range of {len} bytes at {addr} runs past the end of the address space"
            )))
        })?;
    Ok((aligned_start, aligned_end - aligned_start))
}
