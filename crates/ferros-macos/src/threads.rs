//! # macOS Thread Management
//!
//! Thread enumeration and management for macOS debugger.
//!
//! This module handles thread enumeration using Mach APIs. Thread selection belongs
//! to the portable engine ([`ferros_core::Session`]), not to the backend.
//!
//! ## Mach APIs Used
//!
//! - **task_threads()**: Enumerate threads in a task
//! - **thread_info(THREAD_EXTENDED_INFO)**: Read a thread's `pthread` name
//! - **mach_port_deallocate()**: Release thread ports
//! - **vm_deallocate()**: Free memory allocated by task_threads()
//!
//! ## References
//!
//! - [task_threads(3) man page](https://developer.apple.com/documentation/kernel/1402149-task_threads/)

use std::mem;

use ferros_core::error::Result;
use libc::{mach_msg_type_number_t, thread_act_t, vm_address_t, vm_size_t};
#[cfg(target_os = "macos")]
use mach2::kern_return::KERN_SUCCESS;
#[cfg(target_os = "macos")]
use mach2::task::task_threads;
#[cfg(target_os = "macos")]
use mach2::traps::mach_task_self;

use crate::ffi;

/// Thread management functions for macOS debugger.
pub(crate) struct ThreadManager;

impl ThreadManager
{
    /// Deallocate memory allocated by `task_threads()`.
    ///
    /// This is an internal helper method that frees the memory allocated by the
    /// Mach API `task_threads()`. The Mach API allocates memory for the thread
    /// array that must be freed using `vm_deallocate()`.
    ///
    /// ## Parameters
    ///
    /// - `threads`: Pointer to the thread array allocated by `task_threads()`
    /// - `count`: Number of threads in the array
    ///
    /// ## Safety
    ///
    /// This function is safe to call with any pointer and count. It checks for null
    /// pointers and zero counts before attempting to deallocate.
    ///
    /// ## Mach API
    ///
    /// Uses `vm_deallocate()` to free the memory:
    /// - See: [vm_deallocate documentation](https://developer.apple.com/documentation/kernel/1585284-vm_deallocate/)
    pub(crate) fn deallocate_threads_array(threads: *mut thread_act_t, count: mach_msg_type_number_t)
    {
        if threads.is_null() || count == 0 {
            return;
        }

        let size = (count as usize).saturating_mul(mem::size_of::<thread_act_t>()) as vm_size_t;
        // SAFETY: `threads` and `count` came from `task_threads`, which allocated the
        // buffer in `mach_task_self()` via Mach VM; we checked `threads` is non-null and `count > 0`.
        unsafe {
            let _ = ffi::vm_deallocate(mach_task_self(), threads as vm_address_t, size);
        }
    }

    /// Enumerate the threads of `task` from the operating system.
    ///
    /// Returns the current set of thread ports. The ports in `previous` (the list
    /// returned by the last call, if any) are deallocated after the new list has been
    /// obtained, never before: a thread that still exists keeps its port name, so a
    /// `ThreadId` names the same thread across stops.
    ///
    /// ## Mach API: task_threads()
    ///
    /// ```c
    /// kern_return_t task_threads(
    ///     task_t target_task,           // Task port from task_for_pid()
    ///     thread_act_array_t *act_list, // Output: array of thread ports
    ///     mach_msg_type_number_t *count // Output: number of threads
    /// );
    /// ```
    ///
    /// **Returns**: Array of thread ports. The memory must be freed using `vm_deallocate()`.
    ///
    /// See: [task_threads documentation](https://developer.apple.com/documentation/kernel/1537751-task_threads/)
    ///
    /// ## Errors
    ///
    /// Returns `DebuggerError::Backend` with the `kern_return_t` if `task_threads()` fails;
    /// `previous` is then left untouched.
    pub(crate) fn refresh_thread_list(task: libc::mach_port_t, previous: &[thread_act_t]) -> Result<Vec<thread_act_t>>
    {
        // SAFETY: `threads` and `thread_count` are valid out-pointers for `task_threads`;
        // on `KERN_SUCCESS`, `threads` points to `thread_count` valid `thread_act_t` values
        // which are copied before `deallocate_threads_array` frees the kernel buffer, and
        // `previous` contains send rights owned by the caller that are released once.
        unsafe {
            let mut threads: *mut thread_act_t = std::ptr::null_mut();
            let mut thread_count: mach_msg_type_number_t = 0;
            let result = task_threads(task, &raw mut threads, &raw mut thread_count);
            if result != KERN_SUCCESS {
                return Err(crate::error::mach_failure("task_threads", result).into());
            }

            let list = if threads.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(threads, thread_count as usize).to_vec()
            };
            Self::deallocate_threads_array(threads, thread_count);

            // Release the previous rights only now, so names of live threads stay stable.
            for thread in previous {
                let _ = ffi::mach_port_deallocate(mach_task_self(), *thread);
            }

            Ok(list)
        }
    }

    /// The `pthread` name of `thread` (set by `pthread_setname_np`, which
    /// `std::thread::Builder::name` calls), or `None` for an unnamed thread.
    ///
    /// Reads `pth_name` of `struct thread_extended_info` (`<mach/thread_info.h>`) with
    /// `thread_info(THREAD_EXTENDED_INFO)`. A name that is not UTF-8 is decoded lossily.
    ///
    /// ## Errors
    ///
    /// Returns `DebuggerError::Backend` with the `kern_return_t` if `thread_info()` fails.
    pub(crate) fn thread_name(thread: thread_act_t) -> Result<Option<String>>
    {
        // `struct thread_extended_info`: two u64 times, eight i32 fields, then
        // `char pth_name[MAXTHREADNAMESIZE]` (64): 112 bytes, 28 natural_t words.
        const THREAD_EXTENDED_INFO: libc::natural_t = 5;
        const THREAD_EXTENDED_INFO_COUNT: mach_msg_type_number_t = 28;
        const NAME_OFFSET: usize = 48;
        const NAME_SIZE: usize = 64;

        let mut info = [0_u32; THREAD_EXTENDED_INFO_COUNT as usize];
        let mut count = THREAD_EXTENDED_INFO_COUNT;
        // SAFETY: `info` is THREAD_EXTENDED_INFO_COUNT natural_t words, and `count` tells
        // the kernel so; `thread` is a send right the caller holds.
        let result = unsafe {
            ffi::thread_info(
                thread,
                THREAD_EXTENDED_INFO,
                info.as_mut_ptr().cast::<libc::c_int>(),
                &raw mut count,
            )
        };
        if result != KERN_SUCCESS {
            return Err(crate::error::mach_failure("thread_info", result).into());
        }
        let bytes: Vec<u8> = info.iter().flat_map(|word| word.to_ne_bytes()).collect();
        let filled = (count as usize * mem::size_of::<u32>()).min(bytes.len());
        let name = bytes
            .get(NAME_OFFSET..filled.min(NAME_OFFSET + NAME_SIZE))
            .unwrap_or_default();
        let name = name.split(|&byte| byte == 0).next().unwrap_or_default();
        Ok((!name.is_empty()).then(|| String::from_utf8_lossy(name).into_owned()))
    }
}
