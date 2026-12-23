//! Zero-sized no-op [`ReplyFaultInjector`] compiled when neither `test` nor the
//! `test-util` feature is active.

use std::time::Duration;

use libc::mach_port_t;

use super::SUSPEND_RETRY_BUDGET;

/// Zero-sized no-op fault injector for builds without `test-util`.
#[derive(Debug, Clone, Default)]
pub(crate) struct ReplyFaultInjector
{
    _private: (),
}

const _: () = assert!(std::mem::size_of::<ReplyFaultInjector>() == 0);

impl ReplyFaultInjector
{
    #[inline(always)]
    pub(crate) fn sample_detach_suspend_count(&self) {}

    #[inline(always)]
    pub(crate) fn pause_task_resume_lock_probe(&self) {}

    #[inline(always)]
    pub(crate) fn publish_resume_race(&self) {}

    #[inline(always)]
    pub(super) fn suspend_retry_budget(&self) -> Duration
    {
        SUSPEND_RETRY_BUDGET
    }

    #[inline(always)]
    pub(crate) fn take_continue_ack_timeout(&self, default: Duration) -> Duration
    {
        default
    }

    #[inline(always)]
    pub(super) fn take_thread_freeze_failure(&self) -> bool
    {
        false
    }

    #[inline(always)]
    pub(super) fn take_exception_suspend_failure(&self) -> bool
    {
        false
    }

    #[inline(always)]
    pub(crate) fn defer_detach_stop(&self) -> bool
    {
        false
    }

    #[inline(always)]
    pub(crate) fn release_suspend_retry_before_detach_stop(&self) {}

    #[inline(always)]
    pub(crate) fn report_detach_stop_awaited(&self, _awaited: bool) {}

    #[inline(always)]
    pub(super) fn pause_suspend_retry(&self, _retry: bool) {}

    #[inline(always)]
    pub(super) fn suspend_retry_locked(&self) {}

    #[inline(always)]
    pub(crate) fn release_suspend_retry_for_detach(&self) {}

    #[inline(always)]
    pub(crate) fn detach_handshake_armed(&self) {}

    #[inline(always)]
    pub(super) fn park_loop_for_teardown(&self) {}

    #[cfg(target_os = "macos")]
    #[inline(always)]
    pub(crate) fn queue_teardown_exception(&self, _task: mach_port_t, _exception_port: mach_port_t) -> bool
    {
        false
    }

    #[inline(always)]
    pub(crate) fn unpark_loop(&self) {}

    #[inline(always)]
    pub(super) fn take_signal_suppression_failure(&self) -> bool
    {
        false
    }

    #[inline(always)]
    pub(crate) fn fail_birth_suspend(&self) -> bool
    {
        false
    }

    #[inline(always)]
    pub(super) fn take(&self) -> bool
    {
        false
    }
}
