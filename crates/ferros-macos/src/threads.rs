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
}
