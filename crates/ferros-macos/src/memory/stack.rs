//! Recognizing a stack overflow from the address a bad memory access reported.
//!
//! Every thread's stack grows down towards a **guard area**: memory mapped without any
//! access, so running out of stack faults instead of overwriting something else. The kernel
//! maps the main thread's stack and guard, and libpthread those of other threads
//! (`pthread_create`). Both tag stack and guard `VM_MEMORY_STACK`, so an inaccessible region
//! with that tag, directly below the accessible one that holds the thread's `sp`, is that
//! thread's guard. Rust's runtime also protects the lowest page of the main thread's stack
//! itself (`install_main_guard` in `std/src/sys/pal/unix/stack_overflow.rs`), which loses the
//! tag: that page counts as part of the guard because the kernel's guard is directly below it.
//!
//! An address in the guard is not enough: a program can compute one by mistake with plenty
//! of stack left. [`is_stack_overflow`] also asks that the thread was extending its stack,
//! and says no when it is not sure: a stack the program mapped itself has no tag, and an
//! address computed by adding a register to `sp` can be a wild index.

use std::ffi::CStr;
use std::ops::Range;

use ferros_core::types::{Address, Registers};
use libc::mach_port_t;

use super::read_memory;
use super::regions::{RegionInfo, region_for_address};

/// How many adjacent regions one stack may consist of. A stack is one region until the
/// program changes the protection of a part of it.
const MAX_STACK_REGIONS: usize = 64;

/// Whether the thread with `registers`, which could not access `address`, ran out of stack.
///
/// True when `address` is in the guard area of that thread's own stack and the thread was
/// extending its stack: `sp` is already in the guard (a function made room for its variables
/// and then used it), the instruction pushes through `sp` ([`accesses_through_sp`]), or it is
/// the check that C code makes before a large frame ([`in_stack_check`]).
pub(crate) fn is_stack_overflow(task: mach_port_t, address: u64, registers: &Registers) -> bool
{
    let sp = registers.sp.value();
    let Some(guard) = guard_below(task, sp) else {
        return false;
    };
    if !guard.contains(&address) {
        return false;
    }
    sp < guard.end || accesses_through_sp(task, registers.pc) || in_stack_check(registers.pc.value())
}

/// The guard area of the stack `sp` points into, or that it has run into: the memory without
/// access from `sp` down, with an accessible part of the stack directly above it.
fn guard_below(task: mach_port_t, sp: u64) -> Option<Range<u64>>
{
    let mut region = region_at(task, sp)?;
    for _ in 0..MAX_STACK_REGIONS {
        if is_guard(&region) {
            break;
        }
        if !region.stack {
            return None;
        }
        region = region_at(task, region.start.checked_sub(1)?)?;
    }
    if !is_guard(&region) {
        return None;
    }
    let mut guard = region.start..end_of(&region)?;
    if region.stack {
        let above = region_at(task, guard.end)?;
        if is_guard(&above) && !above.stack {
            guard.end = end_of(&above)?;
        }
    } else {
        // The page Rust's runtime protects; only a tagged guard below shows what it is.
        let below = region_at(task, guard.start.checked_sub(1)?)?;
        if !(is_guard(&below) && below.stack) {
            return None;
        }
        guard.start = below.start;
    }
    let stack = region_at(task, guard.end)?;
    (stack.stack && !is_guard(&stack)).then_some(guard)
}

fn region_at(task: mach_port_t, address: u64) -> Option<RegionInfo>
{
    region_for_address(task, Address::from(address)).ok().flatten()
}

fn end_of(region: &RegionInfo) -> Option<u64>
{
    region.start.checked_add(region.size)
}

fn is_guard(region: &RegionInfo) -> bool
{
    region.protection == 0
}

/// Whether the arm64 instruction at `pc` is a load or store whose base register is `sp`, such
/// as `stp x29, x30, [sp, #-16]!`, the usual start of a function. When it faults, `sp` still
/// has the value from before the push.
///
/// Loads and stores have bit 27 set and bit 25 clear, and their base register in bits 5 to 9,
/// where 31 is `sp`. A register is added to the base when bits 27 to 29 and 21 are set and bit
/// 24 is clear (Arm Architecture Reference Manual, C4.1 "A64 instruction set encoding").
fn accesses_through_sp(task: mach_port_t, pc: Address) -> bool
{
    let Ok(bytes) = read_memory(task, pc, 4) else {
        return false;
    };
    let Ok(bytes) = <[u8; 4]>::try_from(bytes) else {
        return false;
    };
    let instruction = u32::from_le_bytes(bytes);
    let load_or_store = instruction & (1 << 27 | 1 << 25) == 1 << 27;
    let through_sp = instruction >> 5 & 0x1f == 31;
    // `[sp, x9]`: a program computed the offset, so the address says nothing about the stack.
    let register_offset = instruction & (0b111 << 27 | 1 << 24 | 1 << 21) == 0b111 << 27 | 1 << 21;
    load_or_store && through_sp && !register_offset
}

/// Whether `pc` is in `___chkstk_darwin`, the libpthread function that C and C++ code calls
/// before it makes a frame of a page or more. It leaves `sp` alone and, when the frame does
/// not fit, reads the guard on purpose.
///
/// The target maps the system libraries from the same shared cache as ferros, at the same
/// addresses, so ferros's own copy tells. A target with another cache gives no name or
/// another one, and the fault is then reported without naming its cause.
fn in_stack_check(pc: u64) -> bool
{
    let mut info = libc::Dl_info {
        dli_fname: std::ptr::null(),
        dli_fbase: std::ptr::null_mut(),
        dli_sname: std::ptr::null(),
        dli_saddr: std::ptr::null_mut(),
    };
    let Ok(pc) = usize::try_from(pc) else {
        return false;
    };
    // SAFETY: `dladdr` only compares the address with the images ferros has loaded, and
    // `info` is a writable `Dl_info`.
    let found = unsafe { libc::dladdr(pc as *const libc::c_void, &raw mut info) };
    if found == 0 || info.dli_sname.is_null() {
        return false;
    }
    // SAFETY: `dladdr` succeeded, so a non-null `dli_sname` is a NUL-terminated string in a
    // loaded image's symbol table.
    let name = unsafe { CStr::from_ptr(info.dli_sname) };
    name.to_bytes().ends_with(b"__chkstk_darwin")
}
