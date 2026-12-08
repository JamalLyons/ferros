//! # RAII Guards for macOS Debugging Operations
//!
//! This module provides RAII guards that automatically restore state when dropped.
//! These guards ensure that operations like suspending threads are properly cleaned up
//! even if an error occurs.
//!
//! ## Guards
//!
//! - **ThreadSuspendGuard**: Suspends a thread and automatically resumes it on drop
//!
//! ## Example
//!
//! ```rust,no_run
//! use ferros_macos::guards::ThreadSuspendGuard;
//!
//! # let mut session = ferros_macos::new_session()?;
//! # session.attach(ferros_core::types::ProcessId::from(12345))?;
//! let threads = session.threads()?;
//! if let Some(thread_id) = threads.first() {
//!     // On macOS a ThreadId is the Mach thread port name.
//!     let thread_port = thread_id.raw() as u32;
//!     let _guard = ThreadSuspendGuard::new(thread_port)?;
//!     // Thread is suspended, safe to inspect
//!     let regs = session.read_registers_for(*thread_id)?;
//!     // Guard automatically resumes thread when dropped
//! }
//! # Ok::<(), ferros_core::error::DebuggerError>(())
//! ```

use ferros_core::error::Result;
use libc::thread_act_t;

use crate::ffi;

/// RAII guard that suspends a thread and automatically resumes it when dropped.
///
/// This guard ensures that threads are properly resumed even if an error occurs
/// or the code panics. It's useful for temporarily suspending a thread to inspect
/// its state safely.
///
/// ## Example
///
/// ```rust,no_run
/// use ferros_macos::guards::ThreadSuspendGuard;
///
/// # let mut session = ferros_macos::new_session()?;
/// # session.attach(ferros_core::types::ProcessId::from(12345))?;
/// let threads = session.threads()?;
/// if let Some(thread_id) = threads.first() {
///     // On macOS a ThreadId is the Mach thread port name.
///     let thread_port = thread_id.raw() as u32;
///     let _guard = ThreadSuspendGuard::new(thread_port)?;
///     // Thread is suspended, safe to inspect
///     let regs = session.read_registers_for(*thread_id)?;
///     // Guard automatically resumes thread when dropped
/// }
/// # Ok::<(), ferros_core::error::DebuggerError>(())
/// ```
pub struct ThreadSuspendGuard
{
    thread_port: thread_act_t,
    active: bool,
}

impl ThreadSuspendGuard
{
    /// Create a new guard that suspends the specified thread.
    ///
    /// The thread will be automatically resumed when the guard is dropped.
    ///
    /// ## Parameters
    ///
    /// - `thread_port`: The Mach thread port to suspend
    ///
    /// ## Errors
    ///
    /// - `DebuggerError::Backend` with the `kern_return_t` of a failed `thread_suspend()`
    pub fn new(thread_port: thread_act_t) -> Result<Self>
    {
        unsafe {
            let result = ffi::thread_suspend(thread_port);
            if result != mach2::kern_return::KERN_SUCCESS {
                return Err(crate::error::mach_failure("thread_suspend", result).into());
            }
        }

        Ok(Self {
            thread_port,
            active: true,
        })
    }

    /// Manually resume the thread before the guard is dropped.
    ///
    /// This is useful if you want to resume the thread early. After calling
    /// this method, dropping the guard will be a no-op.
    pub fn resume(mut self) -> Result<()>
    {
        if self.active {
            unsafe {
                let result = ffi::thread_resume(self.thread_port);
                if result != mach2::kern_return::KERN_SUCCESS {
                    return Err(crate::error::mach_failure("thread_resume", result).into());
                }
            }
            self.active = false;
        }
        Ok(())
    }
}

impl Drop for ThreadSuspendGuard
{
    fn drop(&mut self)
    {
        if self.active {
            // Best effort resume - ignore errors
            unsafe {
                let _ = ffi::thread_resume(self.thread_port);
            }
        }
    }
}
