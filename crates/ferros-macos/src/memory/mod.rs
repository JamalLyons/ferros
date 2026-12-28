//! # macOS Memory Operations
//!
//! Memory reading and writing using Mach APIs.
//!
//! On macOS, we use `mach_vm_read_overwrite()` and `vm_write()` to access process memory.
//! These are Mach APIs that work with task ports obtained from `task_for_pid()`.
//!
//! ## Mach Memory APIs
//!
//! - **mach_vm_read_overwrite()**: Read memory from a target process into a caller-owned buffer
//! - **vm_write()**: Write memory to a target process
//! - **mach_vm_region_recurse()**: Enumerate memory regions in a process
//! - **mach_vm_protect()**: Change memory protection flags
//!
//! ## Modules
//!
//! - `mod.rs` (this file): `read_memory`, `read_memory_into`, and the writes
//!   (`write_memory`, `write_memory_all_or_nothing`, rollback and cache flush).
//! - `cache.rs`: [`MemoryCache`], a page cache over `read_memory`.
//! - `protect.rs`: [`MemoryProtectionGuard`], `change_protection`, `aligned_range`.
//! - `regions.rs`: [`get_memory_regions`], the region checks (`ensure_readable_span`,
//!   `ensure_range*`, `region_for_address`) and region names.
//! - `stack.rs`: `is_stack_overflow`, whether a bad access is a thread running out of stack.
//! - `tests.rs`: unit tests.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Reads ----`: `read_memory`, `read_memory_into`, `read_overwrite`, `read_checked_span`.
//! - `---- Writes ----`: `write_memory`, `write_memory_all_or_nothing`, then the `write_with_*` /
//!   `write_restoring*` / `restore_failed_write` helpers that make text writable, write, restore
//!   protection, and roll back a partial write; `with_context`; `flush_caches` after a code write.
//!
//! ## References
//!
//! - [mach_vm_read_overwrite(3) man page](https://developer.apple.com/documentation/kernel/1585350-mach_vm_read_overwrite/)
//! - [vm_write(3) man page](https://developer.apple.com/documentation/kernel/1585462-vm_write/)
//! - [mach_vm_region_recurse(3) man page](https://developer.apple.com/documentation/kernel/1402149-mach_vm_region_recurse/)
//! - [mach_vm_protect(3) man page](https://developer.apple.com/documentation/kernel/1402149-mach_vm_protect/)

use std::cmp::min;

use ferros_core::BackendError;
use ferros_core::error::{DebuggerError, Result};
use ferros_core::types::Address;
use libc::{c_int, mach_port_t, vm_map_t, vm_offset_t};
use mach2::kern_return::KERN_SUCCESS;
use mach2::message::mach_msg_type_number_t;
use mach2::vm::{mach_vm_machine_attribute, mach_vm_read_overwrite};
use mach2::vm_attributes::{MATTR_CACHE, MATTR_VAL_CACHE_FLUSH, vm_machine_attribute_val_t};
use mach2::vm_types::{mach_vm_address_t, mach_vm_size_t};
use once_cell::sync::Lazy;

use crate::error::{mach_failure, vm_read_error};
use crate::{constants, ffi};

mod cache;
mod protect;
mod regions;
mod stack;
#[cfg(all(test, target_os = "macos"))]
mod tests;

pub use cache::MemoryCache;
pub use protect::MemoryProtectionGuard;
use protect::change_protection;
pub use regions::get_memory_regions;
use regions::{RegionInfo, ensure_range, ensure_readable_span, range_end};
pub(crate) use stack::is_stack_overflow;

static SYSTEM_PAGE_SIZE: Lazy<usize> = Lazy::new(|| {
    // SAFETY: `sysconf(_SC_PAGESIZE)` has no pointer arguments and is thread-safe.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(size).ok().filter(|&size| size > 0).unwrap_or(4096)
});

fn page_align_down(value: u64, page_size: usize) -> u64
{
    let mask = !(page_size as u64 - 1);
    value & mask
}

// ---- Reads ----
/// Read memory from a Mach task
///
/// Uses `mach_vm_read_overwrite()` to read memory from the target process in bounded chunks.
/// The data is streamed directly into the returned `Vec<u8>` to avoid transient Mach allocations.
///
/// ## Parameters
///
/// - `task`: Mach task port obtained from `task_for_pid()`
/// - `addr`: Virtual address in the target process to read from
/// - `len`: Number of bytes to read
///
/// ## Returns
///
/// A `Vec<u8>` of exactly `len` bytes. The read is all or nothing.
///
/// ## Errors
///
/// The error wraps a [`BackendError`], classified while the
/// kernel's answer is still known:
/// - `NotFound` if any byte of the range is unmapped
/// - `PermissionDenied` (as [`DebuggerError::PermissionDenied`]) if a byte is mapped but
///   not readable
/// - `Os` with the native code and the address for any other failure
///
/// ## No `Io` compatibility adapter
///
/// Before issue #216 these failures were `DebuggerError::Io` with an
/// [`ErrorKind`](std::io::ErrorKind). They are not mapped back to `Io` for older callers,
/// and no adapter that does so is provided: the `Backend` boundary turned an `Io` read
/// error into `Os { code: -1 }`, losing the category every caller needs, and every caller
/// in the workspace matches the typed errors above. The crate is unpublished (`0.0.0`),
/// so there are no outside callers to keep. The same holds for [`read_memory_into`],
/// [`MemoryCache::read`] and `diagnostics::raw_memory`.
///
/// ## Safety
///
/// This function is marked `unsafe` internally because it calls the Mach API
/// `mach_vm_read_overwrite()`. The function itself is safe to call - all safety
/// checks are performed internally.
///
/// ## Mach API: mach_vm_read_overwrite()
///
/// ```c
/// kern_return_t mach_vm_read_overwrite(
///     vm_map_read_t target_task, // Task port from task_for_pid()
///     mach_vm_address_t address, // Address to read from
///     mach_vm_size_t size,       // Number of bytes to read
///     mach_vm_address_t data,    // Caller-owned destination buffer
///     mach_vm_size_t *outsize    // Output: actual bytes read
/// );
/// ```
pub fn read_memory(task: mach_port_t, addr: Address, len: usize) -> Result<Vec<u8>>
{
    if len == 0 {
        return Ok(Vec::new());
    }
    // Every byte is checked before the buffer is allocated, so a length no mapping can
    // hold (`usize::MAX`, or one running past the end of the address space) fails as
    // `NotFound` without trying to allocate it.
    ensure_readable_span(task, addr, len)?;

    let mut buffer = vec![0u8; len];
    read_checked_span(addr, &mut buffer, |cursor, dst| read_overwrite(task, cursor, dst))?;
    Ok(buffer)
}

/// Read memory directly into an existing buffer without allocating an intermediate Mach buffer.
///
/// All or nothing, like [`read_memory`], with the same errors; returns `dst.len()`.
pub fn read_memory_into(task: mach_port_t, addr: Address, dst: &mut [u8]) -> Result<usize>
{
    if dst.is_empty() {
        return Ok(0);
    }

    ensure_readable_span(task, addr, dst.len())?;
    read_checked_span(addr, dst, |cursor, dst| read_overwrite(task, cursor, dst))
}

/// One `mach_vm_read_overwrite` of `dst.len()` bytes at `cursor` into `dst`: the kernel's
/// result and the byte count it reports.
fn read_overwrite(task: mach_port_t, cursor: u64, dst: &mut [u8]) -> (libc::kern_return_t, mach_vm_size_t)
{
    let mut actual: mach_vm_size_t = 0;
    // SAFETY: `dst` is valid for `dst.len()` writable bytes in this process, which is all
    // the kernel writes; `actual` is a valid out-parameter.
    let result = unsafe {
        mach_vm_read_overwrite(
            task as vm_map_t,
            cursor,
            dst.len() as mach_vm_size_t,
            dst.as_mut_ptr() as mach_vm_address_t,
            &raw mut actual,
        )
    };
    (result, actual)
}

/// Fill `dst` from `addr` in chunks of at most [`constants::MAX_VM_READ_CHUNK`] bytes,
/// after the caller checked that every byte is mapped and readable.
///
/// `read_chunk` is one `mach_vm_read_overwrite` (a seam so tests can make the kernel
/// answer what only a map changing under the read produces). A failed chunk is
/// classified by [`vm_read_error`]; a chunk that reads zero bytes, or more than asked,
/// is `NotFound` rather than a short buffer or an endless loop. A short chunk is
/// continued from where it stopped.
fn read_checked_span(
    addr: Address,
    dst: &mut [u8],
    mut read_chunk: impl FnMut(u64, &mut [u8]) -> (libc::kern_return_t, mach_vm_size_t),
) -> Result<usize>
{
    let mut total = 0usize;
    let mut cursor = addr.value();

    while total < dst.len() {
        let chunk_len = min(constants::MAX_VM_READ_CHUNK, dst.len() - total);
        let (result, actual) = read_chunk(cursor, &mut dst[total..total + chunk_len]);

        if result != KERN_SUCCESS {
            return Err(vm_read_error("mach_vm_read_overwrite", Address::from(cursor), result).into());
        }

        // Every byte was checked readable above, so the kernel stopping short means the
        // map changed under the read. Report it rather than return a short buffer (or,
        // for zero bytes, loop forever).
        if actual == 0 || actual > chunk_len as mach_vm_size_t {
            return Err(BackendError::NotFound(format!(
                "mach_vm_read_overwrite read {} of {} bytes at {}",
                total as u64 + actual,
                dst.len(),
                addr
            ))
            .into());
        }

        total += crate::conv::usize_from_u64(actual);
        cursor += actual;
    }

    Ok(total)
}

/// Read `len` bytes at `addr` from a region already validated by [`ensure_range`].
fn read_checked_region(task: mach_port_t, addr: Address, len: usize, region: &RegionInfo) -> Result<Vec<u8>>
{
    if len == 0 {
        return Ok(Vec::new());
    }
    if (region.protection & libc::VM_PROT_READ as u32) == 0 {
        return Err(BackendError::PermissionDenied(format!("memory at {addr} is not readable")).into());
    }
    let mut buffer = vec![0u8; len];
    read_checked_span(addr, &mut buffer, |cursor, dst| read_overwrite(task, cursor, dst))?;
    Ok(buffer)
}

// ---- Writes ----
/// Write memory to a Mach task
///
/// Uses `vm_write()` to write memory to the target process. The data is copied from
/// the current process's address space into the target process's address space.
///
/// ## Warning
///
/// Writing to memory can crash the target process or cause undefined behavior.
/// Only write to writable memory regions (e.g., stack, heap). Writing to code
/// segments may corrupt the program or cause crashes.
///
/// ## Parameters
///
/// - `task`: Mach task port obtained from `task_for_pid()`
/// - `addr`: Virtual address in the target process to write to
/// - `data`: Slice of bytes to write
///
/// ## Returns
///
/// The number of bytes written (should equal `data.len()` on success).
///
/// ## Errors
///
/// Returns an `Io` error if:
/// - The address is invalid or not accessible
/// - Insufficient permissions to write the memory
/// - The memory region is read-only
/// - The write would cross a memory region boundary
///
/// ## Safety
///
/// This function is marked `unsafe` internally because it calls the Mach API `vm_write()`.
/// The function itself is safe to call - all safety checks are performed internally.
///
/// ## Mach API: vm_write()
///
/// ```c
/// kern_return_t vm_write(
///     vm_map_t target_task,    // Task port from task_for_pid()
///     vm_address_t address,    // Address to write to
///     vm_offset_t data,        // Pointer to data to write
///     mach_msg_type_number_t data_count // Number of bytes to write
/// );
/// ```
///
/// ## Instruction cache
///
/// `vm_write()` changes memory, not the instruction caches of the cores the target runs
/// on. A thread that has the old instruction cached keeps executing it: it runs past a
/// new `brk`, or traps on a `brk` that has been replaced (issue #80). After every write
/// the written range is flushed with `MATTR_CACHE`, as LLDB's debugserver does, so the
/// next instruction any thread fetches there is the one in memory.
///
/// See: [vm_write(3) man page](https://developer.apple.com/documentation/kernel/1585462-vm_write/)
pub fn write_memory(task: mach_port_t, addr: Address, data: &[u8]) -> Result<usize>
{
    if data.is_empty() {
        return Ok(0);
    }
    let count = write_count(addr, data.len())?;
    ensure_range(task, addr, data.len())?;
    write_checked_range(task, addr, data, count)?;
    Ok(data.len())
}

fn write_count(addr: Address, len: usize) -> Result<mach_msg_type_number_t>
{
    mach_msg_type_number_t::try_from(len).map_err(|_| {
        DebuggerError::InvalidArgument(format!(
            "a write of {len} bytes at 0x{:016x} is larger than vm_write accepts",
            addr.value()
        ))
    })
}

/// Write `data` at `addr` and flush instruction caches, after the caller has already
/// verified that `[addr, addr + data.len())` lies inside one mapped region.
fn write_checked_range(task: mach_port_t, addr: Address, data: &[u8], count: mach_msg_type_number_t) -> Result<()>
{
    // SAFETY: `data` is readable for `count` (`data.len()`) bytes and outlives the call;
    // `vm_write` validates `task` and target address `addr`.
    unsafe {
        let result = ffi::vm_write(
            task as vm_map_t,
            crate::conv::usize_from_u64(addr.value()),
            data.as_ptr() as vm_offset_t,
            count,
        );

        if result != KERN_SUCCESS {
            return Err(mach_failure(format_args!("vm_write at {addr}"), result).into());
        }
    }

    flush_caches(task, addr, data.len())
}

/// Write `data` at `addr`, all or nothing, making a read-only page writable if needed.
///
/// The target region is queried once. Writable pages are written directly (falling back to
/// [`MemoryProtectionGuard`] if the direct write fails); non-writable pages (such as code
/// pages) skip the doomed direct write, transition straight to [`MemoryProtectionGuard`]
/// using the fetched region info, write, and restore the original protection.
///
/// ## All or nothing
///
/// This is what `Backend::write_memory` promises the engine, which rolls back its own
/// multi-site trap updates assuming a failed write changed nothing (issue #133). Most
/// failures happen before any byte is written: an unmapped range, a range that crosses
/// a region boundary (checked first), or a refused protection change. But `vm_write`
/// can succeed and the cache flush after it fail, which leaves memory changed. So the
/// bytes in the range are read before the write; if the write fails and memory no
/// longer holds them, they are written back the same way and the original error is
/// returned.
///
/// A failed or incomplete snapshot prevents the write. If rollback itself fails, the
/// error says that memory may be partly written.
///
/// ## Protection restore
///
/// A write that had to make the range writable fails if the original protection cannot
/// be put back afterwards (issue #139), even though the bytes were written: a code page
/// left `rw-` faults the moment the target executes it. The written bytes are then
/// rolled back as for any other failed write, and the error names the address and the
/// protection that could not be restored, because the range stays writable and not
/// executable.
pub fn write_memory_all_or_nothing(task: mach_port_t, addr: Address, data: &[u8]) -> Result<()>
{
    write_memory_all_or_nothing_with(task, addr, data, ensure_range, write_checked_range, change_protection)
}

fn write_memory_all_or_nothing_with(
    task: mach_port_t,
    addr: Address,
    data: &[u8],
    mut query_region: impl FnMut(mach_port_t, Address, usize) -> Result<RegionInfo>,
    mut write_range: impl FnMut(mach_port_t, Address, &[u8], mach_msg_type_number_t) -> Result<()>,
    mut restore: impl FnMut(mach_port_t, mach_vm_address_t, mach_vm_size_t, c_int) -> Result<()>,
) -> Result<()>
{
    if data.is_empty() {
        return Ok(());
    }
    let region = query_region(task, addr, data.len())?;
    let snapshot_region = region.clone();
    let mut initial_region = Some(region);
    write_restoring_using_snapshot(
        task,
        addr,
        data,
        |task, addr, len| read_checked_region(task, addr, len, &snapshot_region),
        |task, addr, data| {
            let region = match initial_region.take() {
                Some(region) => region,
                // Rollback re-queries the region because the failed write may have
                // left its protection changed (for example, after a failed restore).
                None => query_region(task, addr, data.len())?,
            };
            write_with_protection_for_region_with(task, addr, data, &region, &mut write_range, &mut restore)
        },
    )
}

/// Write `data` at `addr`, making a non-writable region writable for the write and
/// restoring its original protection afterwards.
#[cfg(any(test, feature = "test-util"))]
fn write_with_protection(task: mach_port_t, addr: Address, data: &[u8]) -> Result<()>
{
    write_with_protection_using(task, addr, data, change_protection)
}

/// [`write_with_protection`], with `restore` putting back the original protection (a
/// seam so tests can make the restore fail).
#[cfg(any(test, feature = "test-util"))]
fn write_with_protection_using(
    task: mach_port_t,
    addr: Address,
    data: &[u8],
    restore: impl FnMut(mach_port_t, mach_vm_address_t, mach_vm_size_t, c_int) -> Result<()>,
) -> Result<()>
{
    if data.is_empty() {
        return Ok(());
    }
    let region = ensure_range(task, addr, data.len())?;
    write_with_protection_for_region_with(task, addr, data, &region, write_checked_range, restore)
}

fn write_with_protection_for_region_with(
    task: mach_port_t,
    addr: Address,
    data: &[u8],
    region: &RegionInfo,
    mut write_range: impl FnMut(mach_port_t, Address, &[u8], mach_msg_type_number_t) -> Result<()>,
    restore: impl FnMut(mach_port_t, mach_vm_address_t, mach_vm_size_t, c_int) -> Result<()>,
) -> Result<()>
{
    if data.is_empty() {
        return Ok(());
    }
    let count = write_count(addr, data.len())?;
    if (region.protection & libc::VM_PROT_WRITE as u32) != 0 {
        match write_range(task, addr, data, count) {
            Ok(()) => return Ok(()),
            Err(first) => {
                tracing::debug!(
                    "Direct write at 0x{:016x} failed ({first}); retrying with the page made writable",
                    addr.value()
                );
            }
        }
    }
    let guard = MemoryProtectionGuard::make_writable_for_region(task, addr, data.len(), region)?;
    let written = write_range(task, addr, data, count);
    match (written, guard.restore_with(restore)) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(restore)) => Err(with_context(error, |message| format!("{message}; {restore}"))),
    }
}

/// Run `write`, and if it fails, put back the bytes the range held before it (see
/// [`write_memory_all_or_nothing`]).
#[cfg(test)]
fn write_restoring(
    task: mach_port_t,
    addr: Address,
    data: &[u8],
    write: impl FnMut(mach_port_t, Address, &[u8]) -> Result<()>,
) -> Result<()>
{
    write_restoring_using_snapshot(task, addr, data, read_memory, write)
}

#[cfg(any(test, feature = "test-util"))]
pub(crate) fn write_with_short_snapshot(task: mach_port_t, addr: Address, data: &[u8]) -> Result<()>
{
    write_restoring_using_snapshot(
        task,
        addr,
        data,
        |task, addr, len| read_memory(task, addr, len.saturating_sub(1)),
        write_with_protection,
    )
}

fn write_restoring_using_snapshot(
    task: mach_port_t,
    addr: Address,
    data: &[u8],
    snapshot: impl FnOnce(mach_port_t, Address, usize) -> Result<Vec<u8>>,
    mut write: impl FnMut(mach_port_t, Address, &[u8]) -> Result<()>,
) -> Result<()>
{
    let before = snapshot(task, addr, data.len())?;
    if before.len() != data.len() {
        return Err(BackendError::NotFound(format!(
            "write at {addr} refused because the rollback snapshot read {} of {} bytes",
            before.len(),
            data.len()
        ))
        .into());
    }
    let Err(error) = write(task, addr, data) else {
        return Ok(());
    };
    Err(restore_failed_write(task, addr, &before, error, write))
}

/// Keep the original error and put back changed bytes, reporting any rollback failure.
pub(crate) fn restore_failed_write(
    task: mach_port_t,
    addr: Address,
    before: &[u8],
    error: DebuggerError,
    write: impl FnOnce(mach_port_t, Address, &[u8]) -> Result<()>,
) -> DebuggerError
{
    if read_memory(task, addr, before.len()).is_ok_and(|now| now == before) {
        return error;
    }
    match write(task, addr, before) {
        Ok(()) => {
            tracing::warn!(
                "a failed write at 0x{:016x} had changed memory; the original bytes were restored",
                addr.value()
            );
            error
        }
        // The restore can put the bytes back and still fail, as when the cache flush is
        // what failed the first write too: memory then holds its original bytes.
        Err(rollback) if read_memory(task, addr, before.len()).is_ok_and(|now| now == before) => {
            tracing::warn!(
                "a failed write at 0x{:016x} had changed memory; the original bytes are back, but restoring them reported: \
                 {rollback}",
                addr.value()
            );
            error
        }
        Err(rollback) => with_context(error, |message| {
            format!(
                "{message}; restoring the original {} bytes at 0x{:016x} also failed ({rollback}), so that memory may be \
                 partly written",
                before.len(),
                addr.value()
            )
        }),
    }
}

/// `error` with its message rewritten by `context`, keeping its category and code.
///
/// A [`DebuggerError::PermissionDenied`] stays one; any other error becomes the
/// [`BackendError`] the `Backend` boundary would map it to, so a failure that collects
/// more context on its way out never decays into `Os { code: -1 }` text.
fn with_context(error: DebuggerError, context: impl FnOnce(&str) -> String) -> DebuggerError
{
    match error {
        DebuggerError::PermissionDenied(message) => DebuggerError::PermissionDenied(context(&message)),
        DebuggerError::Backend(error) => crate::error::reword(error, context).into(),
        other => crate::error::reword(crate::task::backend_error(other), context).into(),
    }
}

/// Write back data and invalidate instructions cached for `len` bytes at `addr`.
///
/// XNU syncs a page this way when it first maps it executable, never after a later
/// write. The kernel flushes one page per call, so the range is split at page boundaries.
///
/// See: [vm_machine_attribute(3)](https://developer.apple.com/documentation/kernel/1402219-vm_machine_attribute/)
fn flush_caches(task: mach_port_t, addr: Address, len: usize) -> Result<()>
{
    let page_size = *SYSTEM_PAGE_SIZE as u64;
    let mut start = addr.value();
    let end = start
        .checked_add(len as u64)
        .ok_or_else(|| DebuggerError::InvalidArgument(format!("range at 0x{start:016x} overflows")))?;
    while start < end {
        let page_end = page_align_down(start, *SYSTEM_PAGE_SIZE).saturating_add(page_size);
        let size = page_end.min(end) - start;
        let mut value: vm_machine_attribute_val_t = MATTR_VAL_CACHE_FLUSH;
        // SAFETY: `value` is a valid, writable attribute value; the kernel only reads
        // and writes that one value and validates the range in the target map itself.
        let result = unsafe { mach_vm_machine_attribute(task, start, size, MATTR_CACHE, &raw mut value) };
        if result != KERN_SUCCESS {
            return Err(mach_failure(
                format_args!("mach_vm_machine_attribute(MATTR_CACHE) flushing 0x{start:016x}+{size}"),
                result,
            )
            .into());
        }
        start += size;
    }
    Ok(())
}
