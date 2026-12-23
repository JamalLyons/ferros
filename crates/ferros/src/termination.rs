//! Release the program when `SIGTERM` or `SIGHUP` ends ferros (issue #1389).
//!
//! The operating system may kill a traced program when its debugger dies (macOS does), so
//! the default action of these signals would end a program the user only attached to. The
//! terminal UI turns them into messages of its own event loop (`tui/signals.rs`). The other
//! front ends block in places a signal cannot wake (the line editor, a read of stdin, a
//! write to a full pipe), so there the watcher thread itself ends the session:
//!
//! 1. [`Watch::start`] catches the signals, before the program is launched or attached to.
//! 2. [`session_starts`] tells the watch which controller to shut down.
//! 3. On a signal the watcher thread shuts that controller down
//!    ([`Requester::shutdown`]: an attached program is detached with its traps removed, a
//!    launched one is killed), puts the terminal back, and exits with 128 plus the signal's
//!    number.
//!
//! Meanwhile the front end's thread may find its controller gone. It calls [`hold`] before it
//! reports that, so a client sees the output end and no error for the command cut short.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use ferros_controller::Requester;
use ferros_utils::{info, warn};

use crate::platform::{self, SignalWatch};

/// How long the program may take to be released. Only a controller stuck in the operating
/// system (a launch waiting for an authorization dialog) needs more than a moment; ferros
/// then ends without it, so `SIGTERM` always works.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(10);

/// The controller the watch shuts down.
#[derive(Debug, Default)]
struct Current
{
    /// A [`Watch`] is alive.
    watching: bool,
    controller: Option<Requester>,
}

static CURRENT: Mutex<Current> = Mutex::new(Current {
    watching: false,
    controller: None,
});

/// A signal is ending ferros; the process exits once the program is released.
static ENDING: AtomicBool = AtomicBool::new(false);

/// While alive, `SIGTERM` and `SIGHUP` release the program and end ferros. See the
/// [module documentation](self). Only one should be alive at a time.
pub struct Watch
{
    /// `None` only while dropping.
    signals: Option<SignalWatch>,
}

impl Watch
{
    /// Catch the signals from now on. When they cannot be caught, a warning is logged and
    /// they keep their default action.
    #[must_use]
    pub fn start() -> Option<Self>
    {
        CURRENT.lock().unwrap_or_else(PoisonError::into_inner).watching = true;
        match platform::watch_termination_signals(end) {
            Ok(signals) => Some(Self { signals: Some(signals) }),
            Err(error) => {
                warn!("cannot catch SIGTERM and SIGHUP: {error}");
                *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Current::default();
                None
            }
        }
    }
}

impl Drop for Watch
{
    fn drop(&mut self)
    {
        // First end and join the watcher thread: a signal it is serving still needs the
        // controller, and a front end that returns meanwhile waits here for the exit.
        drop(self.signals.take());
        *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Current::default();
    }
}

/// `controller` is about to launch or attach: a signal from now on shuts it down. Called
/// before the start, since a signal that arrives during an attach must detach too. Does
/// nothing without a [`Watch`], and never returns once a signal is ending ferros.
pub fn session_starts(controller: &Requester)
{
    let mut current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
    if current.watching {
        current.controller = Some(controller.clone());
    }
}

/// Block for good if a signal is ending ferros; otherwise return at once. A front end calls
/// this before it writes or acts on what a command answered: the answer may only be that the
/// controller is gone.
pub fn hold()
{
    while ENDING.load(Ordering::SeqCst) {
        thread::park();
    }
}

/// Release the program and exit, on the watcher thread. `signal` is the number caught.
fn end(signal: i32)
{
    // Kept until the exit, so no session starts behind this one.
    let current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
    let name = platform::signal_name(signal).unwrap_or("a signal");
    info!("{name} received: releasing the program and exiting");
    ENDING.store(true, Ordering::SeqCst);
    if let Some(controller) = &current.controller
        && !controller.shutdown(RELEASE_TIMEOUT)
    {
        warn!("the program was not released within {RELEASE_TIMEOUT:?}; exiting anyway");
    }
    platform::restore_terminal();
    std::process::exit(128 + signal);
}
