//! The region map ([`get_memory_regions`]) and the region checks reads, writes, and
//! protection changes make before touching memory.

use ferros_core::BackendError;
use ferros_core::error::{DebuggerError, Result};
use ferros_core::types::{Address, MemoryPermissions, MemoryRegion, MemoryRegionId};
use libc::{c_int, mach_port_t, vm_map_t};
use mach2::kern_return::KERN_SUCCESS;
use mach2::vm::mach_vm_region_recurse;
use mach2::vm_region::{
    VM_REGION_SUBMAP_SHORT_INFO_COUNT_64, vm_region_recurse_info_t, vm_region_submap_short_info_data_64_t,
};
use mach2::vm_statistics::{
    VM_MEMORY_MALLOC, VM_MEMORY_MALLOC_HUGE, VM_MEMORY_MALLOC_LARGE, VM_MEMORY_MALLOC_MEDIUM, VM_MEMORY_MALLOC_SMALL,
    VM_MEMORY_MALLOC_TINY, VM_MEMORY_STACK,
};
use mach2::vm_types::{mach_vm_address_t, mach_vm_size_t, natural_t};

use super::protect::protection_label;
use crate::error::{MachError, mach_failure};

/// Get memory regions for a Mach task
///
/// Uses `mach_vm_region_recurse()` to enumerate all memory regions in the target process.
/// This iterates through the entire virtual address space, collecting information
/// about each contiguous memory region (code segments, data segments, stack, heap, etc.).
///
/// ## Parameters
///
/// - `task`: Mach task port obtained from `task_for_pid()`
///
/// ## Returns
///
/// A vector of `MemoryRegion` structs, each representing a contiguous memory region
/// with its start address, end address, permissions, and optional name.
///
/// ## Errors
///
/// Returns a categorized Mach error that keeps the `kern_return_t` if the query fails,
/// for example `MACH_SEND_INVALID_DEST` once the task has exited.
///
/// ## Implementation Details
///
/// The function iterates through memory regions by:
/// 1. Starting at address 0
/// 2. Calling `mach_vm_region_recurse()` to get information about the region at the current address
/// 3. Converting protection flags to a permission string (r/w/x)
/// 4. Moving to the next address (current address + region size)
/// 5. Repeating until `KERN_INVALID_ADDRESS` marks the end of the address space
pub fn get_memory_regions(task: mach_port_t) -> Result<Vec<MemoryRegion>>
{
    let mut regions = Vec::new();
    let mut address: mach_vm_address_t = 0;
    let mut region_id = 0usize;
    let mut depth: natural_t = 0;

    // SAFETY: `address`, `size`, `depth`, `info`, and `info_count` are valid, writable
    // stack locals sized for `VM_REGION_SUBMAP_SHORT_INFO_COUNT_64`; `mach_vm_region_recurse`
    // validates `task`.
    unsafe {
        loop {
            let mut size: mach_vm_size_t = 0;
            let mut info = vm_region_submap_short_info_data_64_t::default();
            let mut info_count = VM_REGION_SUBMAP_SHORT_INFO_COUNT_64;

            let result = mach_vm_region_recurse(
                task as vm_map_t,
                &raw mut address,
                &raw mut size,
                &raw mut depth,
                &raw mut info as vm_region_recurse_info_t,
                &raw mut info_count,
            );

            if result == libc::KERN_INVALID_ADDRESS {
                break;
            }
            if result != KERN_SUCCESS {
                return Err(mach_failure("mach_vm_region_recurse", result).into());
            }

            if info.is_submap != 0 {
                depth += 1;
                continue;
            }

            let perms = protection_to_permissions(info.protection);
            // Try to get name from user_tag first, then fall back to heuristics
            let name = region_name_from_user_tag(info.user_tag).or_else(|| region_name_from_heuristics(info.protection));

            regions.push(MemoryRegion::new(
                MemoryRegionId::new(region_id),
                Address::from(address),
                Address::from(address + size),
                perms,
                name,
            ));
            region_id += 1;

            // Move to the next memory region
            // The next region starts right after this one ends
            address += size;
        }
    }

    Ok(regions)
}

#[derive(Debug, Clone)]
pub(super) struct RegionInfo
{
    pub(super) start: mach_vm_address_t,
    pub(super) size: mach_vm_size_t,
    pub(super) protection: u32,
    pub(super) max_protection: u32,
    /// Tagged as part of a thread's stack by whoever mapped it: the kernel for the main
    /// thread, libpthread for the others. The guard area below a stack has the tag too.
    pub(super) stack: bool,
}

/// The end of `[addr, addr + len)`, or `NotFound` when it runs past the end of the
/// address space, where no byte can be mapped.
pub(super) fn range_end(addr: Address, len: usize) -> Result<u64>
{
    addr.value().checked_add(len as u64).ok_or_else(|| {
        DebuggerError::from(BackendError::NotFound(format!(
            "range of {len} bytes at {addr} runs past the end of the address space"
        )))
    })
}

/// Check that every byte of `[addr, addr + len)` is mapped and readable.
///
/// The range may span several adjacent regions. A hole is `NotFound` and an unreadable
/// region is `PermissionDenied`, whichever part of the range it falls in, so a read that
/// runs off the end of a mapping fails the same way as one that starts outside it.
pub(super) fn ensure_readable_span(task: mach_port_t, addr: Address, len: usize) -> Result<()>
{
    let end = range_end(addr, len)?;
    let mut cursor = addr.value();
    while cursor < end {
        let at = Address::from(cursor);
        let info = region_for_address(task, at)?
            .ok_or_else(|| DebuggerError::from(BackendError::NotFound(format!("address {at} is not mapped"))))?;
        if (info.protection & libc::VM_PROT_READ as u32) == 0 {
            return Err(BackendError::PermissionDenied(format!("memory at {at} is not readable")).into());
        }
        let next = info.start.saturating_add(info.size);
        if next <= cursor {
            return Err(BackendError::NotFound(format!("address {at} is not mapped")).into());
        }
        cursor = next;
    }
    Ok(())
}

pub(super) fn ensure_range(task: mach_port_t, addr: Address, len: usize) -> Result<RegionInfo>
{
    ensure_range_with_permissions(task, addr, len, None)
}

fn ensure_range_with_permissions(task: mach_port_t, addr: Address, len: usize, required: Option<u32>) -> Result<RegionInfo>
{
    let info = region_for_address(task, addr)?
        .ok_or_else(|| DebuggerError::from(BackendError::NotFound(format!("address {addr} is not mapped"))))?;
    if len == 0 {
        return Ok(info);
    }

    let end = range_end(addr, len)?;
    let region_end = info.start + info.size;

    if end > region_end {
        // A hole after the region is `NotFound`; a mapped neighbour is a range this
        // single-region operation does not handle.
        let next = Address::from(region_end);
        return Err(match region_for_address(task, next)? {
            None => BackendError::NotFound(format!("{len} bytes at {addr} run into unmapped memory at {next}")),
            Some(_) => BackendError::Unsupported(format!("{len} bytes at {addr} cross a memory region boundary at {next}")),
        }
        .into());
    }

    if let Some(mask) = required
        && (info.protection & mask) != mask
    {
        return Err(BackendError::PermissionDenied(format!(
            "memory at {addr} lacks the required permissions ({})",
            protection_label(mask as c_int)
        ))
        .into());
    }

    Ok(info)
}

pub(super) fn region_for_address(task: mach_port_t, addr: Address) -> Result<Option<RegionInfo>>
{
    let mut target = addr.value();
    let mut depth: natural_t = 0;

    // SAFETY: `target`, `size`, `depth`, `info`, and `info_count` are valid, writable
    // stack locals sized for `VM_REGION_SUBMAP_SHORT_INFO_COUNT_64`; `mach_vm_region_recurse`
    // validates `task`.
    unsafe {
        loop {
            let mut size: mach_vm_size_t = 0;
            let mut info = vm_region_submap_short_info_data_64_t::default();
            let mut info_count = VM_REGION_SUBMAP_SHORT_INFO_COUNT_64;

            let result = mach_vm_region_recurse(
                task as vm_map_t,
                &raw mut target,
                &raw mut size,
                &raw mut depth,
                &raw mut info as vm_region_recurse_info_t,
                &raw mut info_count,
            );

            if result == libc::KERN_INVALID_ADDRESS {
                return Ok(None);
            }
            if result != KERN_SUCCESS {
                return Err(BackendError::Os {
                    code: i64::from(result),
                    message: format!("mach_vm_region_recurse at {addr}: {}", MachError::from(result)),
                }
                .into());
            }

            if target > addr.value() {
                return Ok(None);
            }
            if info.is_submap != 0 {
                depth += 1;
                // The kernel replaced target with the enclosing submap's start.
                // Descend at the original query, not the first region in that submap.
                target = addr.value();
                continue;
            }

            return Ok(Some(RegionInfo {
                start: target,
                size,
                protection: info.protection as u32,
                max_protection: info.max_protection as u32,
                stack: info.user_tag == VM_MEMORY_STACK,
            }));
        }
    }
}

pub(super) fn protection_to_permissions(protection: c_int) -> MemoryPermissions
{
    MemoryPermissions::new(
        (protection & libc::VM_PROT_READ) != 0,
        (protection & libc::VM_PROT_WRITE) != 0,
        (protection & libc::VM_PROT_EXECUTE) != 0,
    )
}

fn region_name_from_user_tag(tag: u32) -> Option<String>
{
    match tag {
        VM_MEMORY_STACK => Some("[stack]".to_string()),
        VM_MEMORY_MALLOC
        | VM_MEMORY_MALLOC_SMALL
        | VM_MEMORY_MALLOC_MEDIUM
        | VM_MEMORY_MALLOC_LARGE
        | VM_MEMORY_MALLOC_HUGE
        | VM_MEMORY_MALLOC_TINY => Some("[heap]".to_string()),
        _ => None,
    }
}

/// Generate region names based on heuristics when user_tag doesn't provide one
///
/// This function uses permission flags to infer likely region types.
/// It's not perfect but provides better UX than empty names.
fn region_name_from_heuristics(protection: c_int) -> Option<String>
{
    use libc::{VM_PROT_EXECUTE, VM_PROT_READ, VM_PROT_WRITE};

    // Code segments: readable and executable (typically rx or r-x)
    if (protection & VM_PROT_EXECUTE) != 0 && (protection & VM_PROT_READ) != 0 {
        if (protection & VM_PROT_WRITE) == 0 {
            // Read-only executable = code segment
            return Some("[code]".to_string());
        }
        // Writable executable = self-modifying code (rare, but possible)
        return Some("[code (writable)]".to_string());
    }

    // Data segments: readable, writable, but not executable
    if (protection & VM_PROT_READ) != 0 && (protection & VM_PROT_WRITE) != 0 && (protection & VM_PROT_EXECUTE) == 0 {
        // Could be data segment, but we already handle heap via user_tag
        // This might be a data segment or anonymous mapping
        return Some("[data]".to_string());
    }

    // Read-only, non-executable = likely a mapped file or read-only data
    if (protection & VM_PROT_READ) != 0 && (protection & VM_PROT_WRITE) == 0 && (protection & VM_PROT_EXECUTE) == 0 {
        return Some("[rodata]".to_string());
    }

    None
}
