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

impl std::fmt::Debug for ThreadSuspendGuard
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("ThreadSuspendGuard")
            .field("thread_port", &self.thread_port)
            .field("active", &self.active)
            .finish()
    }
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
        // SAFETY: `thread_suspend` is a Mach kernel call that validates `thread_port`
        // and returns a `kern_return_t` error if the port is invalid or the thread exited.
        let result = unsafe { ffi::thread_suspend(thread_port) };
        if result != mach2::kern_return::KERN_SUCCESS {
            return Err(crate::error::mach_failure("thread_suspend", result).into());
        }

        Ok(Self {
            thread_port,
            active: true,
        })
    }

    #[cfg(any(test, feature = "test-util"))]
    /// Manually resume the thread before the guard is dropped.
    ///
    /// This is useful if you want to resume the thread early. After calling
    /// this method, dropping the guard will be a no-op even if `thread_resume`
    /// returned an error.
    pub fn resume(mut self) -> Result<()>
    {
        if self.active {
            self.active = false;
            let result = call_thread_resume(self.thread_port);
            if result != mach2::kern_return::KERN_SUCCESS {
                return Err(crate::error::mach_failure("thread_resume", result).into());
            }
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
            let _ = call_thread_resume(self.thread_port);
        }
    }
}

#[cfg(not(test))]
fn call_thread_resume(thread_port: thread_act_t) -> mach2::kern_return::kern_return_t
{
    // SAFETY: `thread_port` is the Mach thread port previously suspended by this guard;
    // `thread_resume` validates the port and returns a `kern_return_t` error if it is no longer valid.
    unsafe { ffi::thread_resume(thread_port) }
}

#[cfg(test)]
type ResumeHook = Box<dyn FnMut(thread_act_t) -> mach2::kern_return::kern_return_t>;

#[cfg(test)]
thread_local! {
    static RESUME_HOOK: std::cell::RefCell<Option<ResumeHook>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn call_thread_resume(thread_port: thread_act_t) -> mach2::kern_return::kern_return_t
{
    RESUME_HOOK.with(|hook| {
        if let Some(f) = hook.borrow_mut().as_mut() {
            f(thread_port)
        } else {
            // SAFETY: `thread_port` is the Mach thread port previously suspended by this guard;
            // `thread_resume` validates the port and returns a `kern_return_t` error if it is no longer valid.
            unsafe { ffi::thread_resume(thread_port) }
        }
    })
}

#[cfg(test)]
mod tests
{
    use std::cell::Cell;
    use std::rc::Rc;

    use mach2::kern_return::{KERN_INVALID_ARGUMENT, KERN_SUCCESS};

    use super::*;

    struct HookGuard;

    impl Drop for HookGuard
    {
        fn drop(&mut self)
        {
            RESUME_HOOK.with(|hook| {
                *hook.borrow_mut() = None;
            });
        }
    }

    fn install_resume_hook(f: impl FnMut(thread_act_t) -> mach2::kern_return::kern_return_t + 'static) -> HookGuard
    {
        RESUME_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(f));
        });
        HookGuard
    }

    #[test]
    fn failed_resume_is_not_retried_in_drop()
    {
        let calls = Rc::new(Cell::new(0usize));
        let calls_hook = Rc::clone(&calls);
        let _hook = install_resume_hook(move |_| {
            calls_hook.set(calls_hook.get() + 1);
            KERN_INVALID_ARGUMENT
        });

        let guard = ThreadSuspendGuard {
            thread_port: 42,
            active: true,
        };
        let err = guard.resume().expect_err("expected thread_resume failure");
        assert!(err.to_string().contains("thread_resume"), "unexpected error: {err}");
        assert_eq!(
            calls.get(),
            1,
            "Drop must not retry thread_resume after resume() already failed"
        );
    }

    #[test]
    fn successful_resume_is_not_retried_in_drop()
    {
        let calls = Rc::new(Cell::new(0usize));
        let calls_hook = Rc::clone(&calls);
        let _hook = install_resume_hook(move |_| {
            calls_hook.set(calls_hook.get() + 1);
            KERN_SUCCESS
        });

        let guard = ThreadSuspendGuard {
            thread_port: 42,
            active: true,
        };
        guard.resume().expect("expected thread_resume success");
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn drop_resumes_active_guard_once()
    {
        let calls = Rc::new(Cell::new(0usize));
        let calls_hook = Rc::clone(&calls);
        let _hook = install_resume_hook(move |_| {
            calls_hook.set(calls_hook.get() + 1);
            KERN_SUCCESS
        });

        {
            let _guard = ThreadSuspendGuard {
                thread_port: 42,
                active: true,
            };
        }
        assert_eq!(calls.get(), 1);
    }
}
