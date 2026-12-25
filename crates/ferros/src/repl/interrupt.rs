//! Ctrl-C handling.
//!
//! ferros never dies on `SIGINT`. The handler installed by [`install`] only sets a flag;
//! while the debuggee runs, [`wait_for_stop_with_events`] waits for the controller's next
//! event in short slices and turns a set flag into an interrupt request
//! ([`Requester::interrupt`](ferros_controller::Requester::interrupt)), so Ctrl-C stops
//! the debuggee and returns to the prompt.
//! The controller thread, not this loop, waits on the session.
//!
//! Launched debuggees have their own background process group; ferros keeps the
//! terminal foreground. Terminal Ctrl-C reaches only ferros and uses the flag below.
//! A SIGINT sent directly to the program remains a signal stop. With `launch --terminal`
//! the program holds the foreground while it runs, so terminal Ctrl-C is that signal.
//! Ctrl-Z (see `jobs`) also interrupts the program, once per run.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent};
use ferros_core::{Result, StopEvent};
use ferros_utils::warn;

use super::jobs::JobControl;

/// How long [`wait_for_stop_with_events`] waits for an event before it looks at Ctrl-C and Ctrl-Z again.
pub const WAIT_SLICE: Duration = Duration::from_millis(50);

/// Optional wake callback invoked by the `SIGINT` handler thread after setting the flag,
/// so a blocking event loop (such as `rpc::run`) wakes without polling.
type Wake = Arc<dyn Fn() + Send + Sync>;

fn wake_slot() -> &'static Mutex<Option<Wake>>
{
    static WAKE: OnceLock<Mutex<Option<Wake>>> = OnceLock::new();
    WAKE.get_or_init(|| Mutex::new(None))
}

fn notify_wake()
{
    let wake = wake_slot().lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(wake) = wake {
        wake();
    }
}

/// Keeps a `SIGINT` wake callback installed until dropped.
pub struct WakeGuard
{
    previous: Option<Wake>,
}

impl WakeGuard
{
    /// Install `wake` to be called when `SIGINT` arrives; restores the previous callback
    /// on drop.
    #[must_use]
    pub fn install(wake: Wake) -> Self
    {
        let previous = wake_slot().lock().unwrap_or_else(PoisonError::into_inner).replace(wake);
        Self { previous }
    }
}

impl Drop for WakeGuard
{
    fn drop(&mut self)
    {
        let replaced = {
            let mut slot = wake_slot().lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut *slot, self.previous.take())
        };
        drop(replaced);
    }
}

/// Install the `SIGINT` handler and return the flag it sets.
///
/// If the handler cannot be installed (for example a second call in one process), a
/// warning is logged and the returned flag is simply never set.
pub fn install() -> Arc<AtomicBool>
{
    let flag = Arc::new(AtomicBool::new(false));
    let handler_flag = Arc::clone(&flag);
    if let Err(error) = ctrlc::set_handler(move || {
        handler_flag.store(true, Ordering::SeqCst);
        notify_wake();
    }) {
        warn!("could not install the Ctrl-C handler: {error}");
    }
    flag
}

/// Wait until the controller publishes the running debuggee's stop, sending an interrupt
/// request whenever `flag` is set, and once when `jobs` reports Ctrl-Z. Non-terminal
/// controller events published before the stop go to `on_event`, in order.
///
/// # Errors
///
/// The controller's wait error ([`ControllerEvent::WaitFailed`] or
/// [`ControllerEvent::WaitStopped`]), or the controller has stopped.
pub fn wait_for_stop_with_events(
    controller: &Controller,
    flag: &AtomicBool,
    jobs: &dyn JobControl,
    on_event: &mut dyn FnMut(ControllerEvent),
) -> Result<StopEvent>
{
    let mut suspending = false;
    loop {
        let ctrl_c = flag.swap(false, Ordering::SeqCst);
        let ctrl_z = !suspending && jobs.suspend_requested();
        suspending |= ctrl_z;
        if (ctrl_c || ctrl_z)
            && let Err(error) = controller.interrupt()
        {
            // The process may be exiting; its terminal event is still awaited below.
            warn!("interrupt failed: {error}");
        }
        match controller.next_event(Some(WAIT_SLICE))? {
            Some(ControllerEvent::Stopped(event) | ControllerEvent::Exited(event)) => return Ok(event),
            Some(ControllerEvent::WaitFailed(error) | ControllerEvent::WaitStopped(error)) => return Err(error),
            Some(event) => on_event(event),
            None => {}
        }
    }
}
