//! Unit tests for the memory module, against this process's own task port.

use std::cell::{Cell, UnsafeCell};
use std::io::Error;

use mach2::traps::mach_task_self;

use super::protect::aligned_range;
use super::regions::region_for_address;
use super::*;

fn task() -> mach_port_t
{
    // SAFETY: returns this process's own task port; no resource is acquired.
    unsafe { mach_task_self() }
}

/// Bytes of this process that the kernel writes through its task port.
struct Target(UnsafeCell<[u8; 4]>);

impl Target
{
    fn new() -> Self
    {
        Self(UnsafeCell::new([1, 2, 3, 4]))
    }

    fn address(&self) -> Address
    {
        Address::from(self.0.get() as u64)
    }

    fn bytes(&self) -> [u8; 4]
    {
        // SAFETY: the pointer is valid and aligned; no reference to the bytes exists
        // while `vm_write` changes them behind Rust's back.
        unsafe { self.0.get().read_volatile() }
    }
}

fn failure() -> DebuggerError
{
    DebuggerError::Io(Error::other("injected failure"))
}

#[test]
fn write_that_changed_memory_before_failing_is_rolled_back()
{
    // Issue #133: `vm_write` succeeded and the cache flush after it failed.
    let target = Target::new();
    let addr = target.address();
    let calls = Cell::new(0);
    let result = write_restoring(task(), addr, &[9; 4], |task, addr, data| {
        calls.set(calls.get() + 1);
        write_memory(task, addr, data)?;
        if calls.get() == 1 { Err(failure()) } else { Ok(()) }
    });
    assert!(result.unwrap_err().to_string().contains("injected failure"));
    assert_eq!(calls.get(), 2);
    assert_eq!(target.bytes(), [1, 2, 3, 4]);
}

#[test]
fn failed_write_that_changed_nothing_is_not_written_again()
{
    let target = Target::new();
    let addr = target.address();
    let calls = Cell::new(0);
    let result = write_restoring(task(), addr, &[9; 4], |_, _, _| {
        calls.set(calls.get() + 1);
        Err(failure())
    });
    assert!(result.is_err());
    assert_eq!(calls.get(), 1);
    assert_eq!(target.bytes(), [1, 2, 3, 4]);
}

#[test]
fn failed_rollback_reports_memory_may_be_partly_written()
{
    let target = Target::new();
    let addr = target.address();
    let calls = Cell::new(0);
    let result = write_restoring(task(), addr, &[9; 4], |task, addr, data| {
        calls.set(calls.get() + 1);
        if calls.get() == 1 {
            write_memory(task, addr, data)?;
        }
        Err(failure())
    });
    let message = result.unwrap_err().to_string();
    assert!(message.contains("injected failure"), "{message}");
    assert!(message.contains("partly written"), "{message}");
    assert_eq!(target.bytes(), [9; 4]);
}

#[test]
fn rollback_that_restored_the_bytes_but_failed_reports_only_the_write_error()
{
    // Both the write and its restore change memory and then fail, like a cache flush
    // failing after each `vm_write`.
    let target = Target::new();
    let addr = target.address();
    let result = write_restoring(task(), addr, &[9; 4], |task, addr, data| {
        write_memory(task, addr, data)?;
        Err(failure())
    });
    let message = result.unwrap_err().to_string();
    assert!(message.contains("injected failure"), "{message}");
    assert!(!message.contains("partly written"), "{message}");
    assert_eq!(target.bytes(), [1, 2, 3, 4]);
}

/// A read-only page of this process, so a direct `vm_write` is refused and the write
/// goes through [`MemoryProtectionGuard`] like a write to code does.
struct ReadOnlyPage
{
    base: *mut libc::c_void,
    len: usize,
}

impl ReadOnlyPage
{
    fn new() -> Self
    {
        let len = *SYSTEM_PAGE_SIZE;
        // SAFETY: a fresh anonymous private mapping; nothing else refers to it.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_ANON | libc::MAP_PRIVATE,
                -1,
                0,
            )
        };
        assert_ne!(base, libc::MAP_FAILED);
        // SAFETY: the mapping is `len` writable bytes and owned by this value.
        unsafe {
            base.cast::<[u8; 4]>().write_volatile([1, 2, 3, 4]);
            assert_eq!(libc::mprotect(base, len, libc::PROT_READ), 0);
        }
        Self { base, len }
    }

    fn address(&self) -> Address
    {
        Address::from(self.base as u64)
    }

    fn bytes(&self) -> [u8; 4]
    {
        // SAFETY: the mapping stays readable for the lifetime of `self`.
        unsafe { self.base.cast::<[u8; 4]>().read_volatile() }
    }

    fn protection(&self) -> u32
    {
        region_for_address(task(), self.address()).unwrap().unwrap().protection
    }
}

impl Drop for ReadOnlyPage
{
    fn drop(&mut self)
    {
        // SAFETY: unmaps the mapping this value created and nothing else uses.
        unsafe { libc::munmap(self.base, self.len) };
    }
}

// Issue #139: a failed protection restore must fail the write, not leave a code page
// writable and non-executable behind an `Ok`.
//
// These tests inject the restore failure because the real backend cannot be made to
// produce one, and the same goes for a write that changes memory and then fails
// (issue #133's second criterion), so the rollback tests above inject that failure
// too. Concretely:
// - The restore asks `mach_vm_protect` for the protection the region had a moment
//   earlier, which never exceeds its maximum, so the kernel refuses it only if the
//   mapping changed in between (unmapped or remapped). The target is suspended while
//   the debugger writes, so nothing can change it, and racing an unmap from another
//   thread in this process would make a nondeterministic test.
// - `vm_write` is checked against one region before it runs (`ensure_range`), and
//   the `MATTR_CACHE` flush after it fails only on a range that is no longer mapped,
//   which again needs the mapping to change between two calls.
// A real-process test in `ferros-tests` would need the same injection reachable from
// outside this crate, which is instrumentation the production path should not carry.
#[test]
fn failed_protection_restore_fails_the_write_and_rolls_it_back()
{
    let page = ReadOnlyPage::new();
    let addr = page.address();
    let restores = Cell::new(0);
    let result = write_restoring(task(), addr, &[9; 4], |task, addr, data| {
        write_with_protection_using(task, addr, data, |_, _, _, _| {
            restores.set(restores.get() + 1);
            Err(failure())
        })
    });
    let message = result.unwrap_err().to_string();
    assert!(message.contains("could not be restored to r--"), "{message}");
    assert!(message.contains(&format!("0x{:016x}", addr.value())), "{message}");
    assert!(message.contains("injected failure"), "{message}");
    // Tried once and retried once; the rollback's own write then needed no guard,
    // because the range was left writable.
    assert_eq!(restores.get(), 2);
    assert_eq!(page.bytes(), [1, 2, 3, 4]);
}

#[test]
fn protection_restore_that_succeeds_on_retry_completes_the_write()
{
    let page = ReadOnlyPage::new();
    let restores = Cell::new(0);
    write_with_protection_using(task(), page.address(), &[9; 4], |task, addr, len, protection| {
        restores.set(restores.get() + 1);
        if restores.get() == 1 {
            Err(failure())
        } else {
            change_protection(task, addr, len, protection)
        }
    })
    .unwrap();
    assert_eq!(restores.get(), 2);
    assert_eq!(page.bytes(), [9; 4]);
    assert_eq!(page.protection(), libc::VM_PROT_READ as u32);
}

#[test]
fn write_through_a_guard_restores_the_protection()
{
    let page = ReadOnlyPage::new();
    write_memory_all_or_nothing(task(), page.address(), &[5, 6, 7, 8]).unwrap();
    assert_eq!(page.bytes(), [5, 6, 7, 8]);
    assert_eq!(page.protection(), libc::VM_PROT_READ as u32);
}

#[test]
fn successful_write_changes_memory_once()
{
    let target = Target::new();
    let addr = target.address();
    write_memory_all_or_nothing(task(), addr, &[5, 6, 7, 8]).unwrap();
    assert_eq!(target.bytes(), [5, 6, 7, 8]);
}

/// A non-writable executable (`r-x`) page of this process, matching code pages where
/// software breakpoints are planted.
struct CodePage
{
    base: *mut libc::c_void,
    len: usize,
}

impl CodePage
{
    fn new() -> Self
    {
        let len = *SYSTEM_PAGE_SIZE;
        // SAFETY: a fresh anonymous private mapping; nothing else refers to it.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_ANON | libc::MAP_PRIVATE,
                -1,
                0,
            )
        };
        assert_ne!(base, libc::MAP_FAILED);
        // SAFETY: the mapping is `len` bytes owned by this value.
        unsafe {
            base.cast::<[u8; 4]>().write_volatile([1, 2, 3, 4]);
            assert_eq!(libc::mprotect(base, len, libc::PROT_READ | libc::PROT_EXEC), 0);
        }
        Self { base, len }
    }

    fn address(&self) -> Address
    {
        Address::from(self.base as u64)
    }

    fn bytes(&self) -> [u8; 4]
    {
        // SAFETY: the mapping stays readable for the lifetime of `self`.
        unsafe { self.base.cast::<[u8; 4]>().read_volatile() }
    }

    fn protection(&self) -> u32
    {
        region_for_address(task(), self.address()).unwrap().unwrap().protection
    }
}

impl Drop for CodePage
{
    fn drop(&mut self)
    {
        // SAFETY: unmaps the mapping this value created and nothing else uses.
        unsafe { libc::munmap(self.base, self.len) };
    }
}

#[test]
fn non_writable_code_page_queries_region_once_and_skips_doomed_write()
{
    let page = CodePage::new();
    let rx = (libc::VM_PROT_READ | libc::VM_PROT_EXECUTE) as u32;
    assert_eq!(page.protection(), rx);

    let region_queries = Cell::new(0);
    let write_calls = Cell::new(0);
    write_memory_all_or_nothing_with(
        task(),
        page.address(),
        &[5, 6, 7, 8],
        |task, addr, len| {
            region_queries.set(region_queries.get() + 1);
            ensure_range(task, addr, len)
        },
        |task, addr, data, count| {
            write_calls.set(write_calls.get() + 1);
            write_checked_range(task, addr, data, count)
        },
        change_protection,
    )
    .unwrap();

    assert_eq!(region_queries.get(), 1);
    assert_eq!(write_calls.get(), 1);
    assert_eq!(page.bytes(), [5, 6, 7, 8]);
    assert_eq!(page.protection(), rx);
}

#[test]
fn non_writable_code_page_rolls_back_and_restores_protection_on_failed_write()
{
    let page = CodePage::new();
    let rx = (libc::VM_PROT_READ | libc::VM_PROT_EXECUTE) as u32;
    assert_eq!(page.protection(), rx);

    let write_calls = Cell::new(0);
    let result = write_memory_all_or_nothing_with(
        task(),
        page.address(),
        &[9; 4],
        ensure_range,
        |task, addr, data, count| {
            let call = write_calls.get() + 1;
            write_calls.set(call);
            write_checked_range(task, addr, data, count)?;
            if call == 1 { Err(failure()) } else { Ok(()) }
        },
        change_protection,
    );

    let message = result.unwrap_err().to_string();
    assert!(message.contains("injected failure"), "{message}");
    assert!(!message.contains("partly written"), "{message}");
    assert_eq!(write_calls.get(), 2);
    assert_eq!(page.bytes(), [1, 2, 3, 4]);
    assert_eq!(page.protection(), rx);
}

#[test]
fn write_across_protection_boundary_fails_without_modifying_memory()
{
    let page = *SYSTEM_PAGE_SIZE;
    // SAFETY: a fresh anonymous private mapping of two pages owned by this test.
    let base = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            2 * page,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_ANON | libc::MAP_PRIVATE,
            -1,
            0,
        )
    };
    assert_ne!(base, libc::MAP_FAILED);
    let boundary = base as usize + page;
    // SAFETY: both pages lie in the mapping above; we unmap them before returning.
    unsafe {
        ((boundary - 2) as *mut [u8; 4]).write_volatile([1, 2, 3, 4]);
        assert_eq!(libc::mprotect(base, page, libc::PROT_READ | libc::PROT_EXEC), 0);
        assert_eq!(libc::mprotect(boundary as *mut libc::c_void, page, libc::PROT_READ), 0);
    }

    let straddle = Address::from((boundary - 2) as u64);
    let error =
        write_memory_all_or_nothing(task(), straddle, &[9; 4]).expect_err("write crossing a protection boundary must fail");
    assert!(
        matches!(error, DebuggerError::Backend(BackendError::Unsupported(_))),
        "{error:?}"
    );
    // SAFETY: both pages are still readable.
    let after = unsafe { ((boundary - 2) as *const [u8; 4]).read_volatile() };
    assert_eq!(after, [1, 2, 3, 4]);

    // SAFETY: unmaps the two pages created above.
    unsafe {
        assert_eq!(libc::munmap(base, 2 * page), 0);
    }
}

// Issue #244: the read failures that only a map changing between the range check and
// `mach_vm_read_overwrite` produces. No real process can be made to unmap memory in
// that window deterministically (the target is suspended while the debugger reads, and
// racing an unmap from another thread here would make a flaky test), so these drive
// `read_checked_span` through its `read_chunk` seam with the kernel's answers.

#[test]
fn invalid_address_after_the_range_check_is_not_found_at_the_failing_chunk()
{
    let mut dst = vec![0u8; constants::MAX_VM_READ_CHUNK + 8];
    let mut calls = Vec::new();
    let error = read_checked_span(Address::from(0x1000u64), &mut dst, |cursor, chunk| {
        calls.push((cursor, chunk.len()));
        if calls.len() == 1 {
            chunk.fill(7);
            (KERN_SUCCESS, chunk.len() as mach_vm_size_t)
        } else {
            (libc::KERN_INVALID_ADDRESS, 0)
        }
    })
    .expect_err("a chunk the kernel refused");
    let failed_at = 0x1000 + constants::MAX_VM_READ_CHUNK as u64;
    assert_eq!(calls, [(0x1000, constants::MAX_VM_READ_CHUNK), (failed_at, 8)]);
    assert!(
        matches!(&error, DebuggerError::Backend(BackendError::NotFound(message))
            if message.contains(&Address::from(failed_at).to_string())),
        "{error:?}"
    );
}

#[test]
fn short_read_then_zero_bytes_is_not_found_and_does_not_loop()
{
    let mut dst = [0u8; 16];
    let mut calls = Vec::new();
    let error = read_checked_span(Address::from(0x2000u64), &mut dst, |cursor, chunk| {
        calls.push((cursor, chunk.len()));
        match calls.len() {
            1 => {
                chunk[..4].fill(9);
                (KERN_SUCCESS, 4)
            }
            2 => (KERN_SUCCESS, 0),
            _ => panic!("read again after the kernel read nothing"),
        }
    })
    .expect_err("a read the kernel stopped short");
    // The short read is continued from where it stopped, then the empty one fails.
    assert_eq!(calls, [(0x2000, 16), (0x2004, 12)]);
    assert!(
        matches!(&error, DebuggerError::Backend(BackendError::NotFound(message))
            if message.contains("read 4 of 16 bytes")),
        "{error:?}"
    );
}

#[test]
fn short_reads_that_complete_the_range_succeed()
{
    let mut dst = [0u8; 8];
    let mut next = 0u8;
    let read = read_checked_span(Address::from(0x3000u64), &mut dst, |_, chunk| {
        let count = chunk.len().min(3);
        for byte in &mut chunk[..count] {
            *byte = next;
            next += 1;
        }
        (KERN_SUCCESS, count as mach_vm_size_t)
    })
    .expect("short reads that fill the buffer");
    assert_eq!(read, 8);
    assert_eq!(dst, [0, 1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn read_longer_than_the_address_space_is_not_found_without_allocating()
{
    // Without the check first, both paths try to allocate `usize::MAX` bytes, which
    // panics (capacity overflow) instead of returning an error.
    let target = Target::new();
    for error in [
        read_memory(task(), target.address(), usize::MAX).expect_err("uncached read of usize::MAX bytes"),
        MemoryCache::new()
            .read(task(), target.address(), usize::MAX)
            .expect_err("cached read of usize::MAX bytes"),
    ] {
        assert!(
            matches!(error, DebuggerError::Backend(BackendError::NotFound(_))),
            "{error:?}"
        );
    }
}

/// Two adjacent VM pages of this process, aligned to their combined size, whose second
/// page is mapped but unreadable (`PROT_NONE`): one cache page of two VM pages around
/// bytes that are readable.
///
/// The second page is not unmapped: tests run in parallel, and another test's `mmap`
/// could take the freed page before this one reads it. A mapped, unreadable page stays
/// a hole for the read, and the cache falls back the same way whatever error the page
/// read returned.
struct HalfReadablePair
{
    base: *mut libc::c_void,
    page: usize,
}

impl HalfReadablePair
{
    fn new() -> Self
    {
        let page = *SYSTEM_PAGE_SIZE;
        // Map four pages so that two of them start on a two-page boundary, then keep
        // only those.
        // SAFETY: a fresh anonymous private mapping; nothing else refers to it.
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                4 * page,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_ANON | libc::MAP_PRIVATE,
                -1,
                0,
            )
        };
        assert_ne!(raw, libc::MAP_FAILED);
        let start = raw as usize;
        let base = (start + 2 * page - 1) & !(2 * page - 1);
        // SAFETY: every range unmapped or protected here lies in the mapping above,
        // which only this value uses.
        unsafe {
            if base > start {
                assert_eq!(libc::munmap(raw, base - start), 0);
            }
            let tail = base + 2 * page;
            if tail < start + 4 * page {
                assert_eq!(libc::munmap(tail as *mut libc::c_void, start + 4 * page - tail), 0);
            }
            (base as *mut [u8; 4]).write_volatile([1, 2, 3, 4]);
            assert_eq!(libc::mprotect((base + page) as *mut libc::c_void, page, libc::PROT_NONE), 0);
        }
        Self {
            base: base as *mut libc::c_void,
            page,
        }
    }

    fn first(&self) -> Address
    {
        Address::from(self.base as u64)
    }

    fn second(&self) -> Address
    {
        Address::from(self.base as u64 + self.page as u64)
    }
}

impl Drop for HalfReadablePair
{
    fn drop(&mut self)
    {
        // SAFETY: unmaps the two pages this value kept.
        unsafe { libc::munmap(self.base, 2 * self.page) };
    }
}

#[test]
fn cache_page_larger_than_a_vm_page_reads_readable_bytes_next_to_a_hole()
{
    let pair = HalfReadablePair::new();
    let cache = MemoryCache::with_page_size(2 * *SYSTEM_PAGE_SIZE);
    // Before the fix the whole cache page was read, which fails on the second VM page.
    let bytes = cache
        .read(task(), pair.first(), 4)
        .unwrap_or_else(|err| panic!("readable bytes next to an unreadable page: {err:?}"));
    assert_eq!(bytes, [1, 2, 3, 4]);

    // The bytes of the hole itself still fail with their own category, and so does a
    // read that runs from readable bytes into it.
    for at in [pair.second(), Address::from(pair.second().value() - 2)] {
        let error = cache.read(task(), at, 4).expect_err("read of the unreadable page");
        assert!(matches!(error, DebuggerError::PermissionDenied(_)), "at {at}: {error:?}");
    }
}

#[test]
fn memory_cache_recovers_from_poisoned_lock()
{
    let target = Target::new();
    let cache = MemoryCache::new();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = cache.pages.write().expect("lock starts unpoisoned");
        panic!("poison MemoryCache::pages");
    }));
    assert!(cache.pages.is_poisoned());

    let bytes = cache
        .read(task(), target.address(), 4)
        .expect("read succeeds after lock poison");
    assert_eq!(bytes, [1, 2, 3, 4]);
    cache.invalidate_range(target.address(), 4);
    cache.clear();
}

#[test]
fn aligned_range_returns_error_on_overflow_near_u64_max()
{
    let page = *SYSTEM_PAGE_SIZE as u64;
    for (addr, len) in [
        (Address::from(u64::MAX), 1usize),
        (Address::from(u64::MAX - 4), 8usize),
        (Address::from(u64::MAX - 8), 4usize),
        (Address::from(u64::MAX - page + 1), 1usize),
    ] {
        let error = aligned_range(addr, len).expect_err("overflowing aligned_range must fail");
        assert!(
            matches!(error, DebuggerError::Backend(BackendError::NotFound(_))),
            "at {addr}+{len}: {error:?}"
        );
    }
}

#[test]
fn aligned_range_aligns_normal_and_boundary_ranges()
{
    let page = *SYSTEM_PAGE_SIZE as u64;
    assert_eq!(aligned_range(Address::from(page + 4), 8).unwrap(), (page, page));
    assert_eq!(aligned_range(Address::from(page - 4), 8).unwrap(), (0, 2 * page));
    let penultimate_page = u64::MAX - 2 * page + 1;
    assert_eq!(
        aligned_range(Address::from(penultimate_page), *SYSTEM_PAGE_SIZE).unwrap(),
        (penultimate_page, page)
    );
}

#[test]
fn protection_to_permissions_maps_vm_prot_bits()
{
    use ferros_core::types::MemoryPermissions;

    use super::regions::protection_to_permissions;

    assert_eq!(protection_to_permissions(0), MemoryPermissions::NONE);
    assert_eq!(
        protection_to_permissions(libc::VM_PROT_READ),
        MemoryPermissions::new(true, false, false)
    );
    assert_eq!(
        protection_to_permissions(libc::VM_PROT_READ | libc::VM_PROT_WRITE),
        MemoryPermissions::new(true, true, false)
    );
    assert_eq!(
        protection_to_permissions(libc::VM_PROT_READ | libc::VM_PROT_EXECUTE),
        MemoryPermissions::new(true, false, true)
    );
    assert_eq!(
        protection_to_permissions(libc::VM_PROT_READ | libc::VM_PROT_WRITE | libc::VM_PROT_EXECUTE),
        MemoryPermissions::new(true, true, true)
    );
}
