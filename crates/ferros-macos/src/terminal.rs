//! POSIX job control for the command-line front end (issue #122).
//!
//! A launched program runs in its own background process group, so the terminal's
//! job-control keys reach only the debugger. Two pieces live here because they need
//! `unsafe` libc calls, which the CLI crate forbids:
//!
//! - [`SuspendCatcher`]: while the program runs, Ctrl-Z (`SIGTSTP`) sets a flag instead
//!   of stopping the debugger, so the front end can interrupt the program first and then
//!   stop itself with [`suspend_process_group`].
//! - [`Foreground`]: hands the terminal foreground (`tcsetpgrp`) and the program's
//!   terminal settings to the program's process group while it runs, and takes both back
//!   at each stop.
//! - [`wait_for_input`]: waits for the terminal on stdin to be readable and tells a hung-up
//!   terminal (its window closed, its pty master gone) from one with input, so the TUI's
//!   input thread never asks crossterm to read a terminal that only returns end of file.
//! - [`TerminalSettings`]: puts the terminal back as ferros found it when a signal ends
//!   ferros while its line editor holds the terminal in raw mode.
//! - [`signal_is_ignored`]: whether ferros was started with a signal ignored (`nohup`).
//! - [`EndingSignals`]: holds back the signals that end ferros while it has helper processes
//!   to end first.

use std::io;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Duration;

use ferros_core::ProcessId;

/// Set by [`on_sigtstp`]; read and cleared by [`SuspendCatcher`].
static SUSPEND_REQUESTED: AtomicBool = AtomicBool::new(false);

/// The `SIGTSTP` handler: only an atomic store, which is async-signal-safe.
extern "C" fn on_sigtstp(_signal: libc::c_int)
{
    SUSPEND_REQUESTED.store(true, Ordering::SeqCst);
}

/// Install `handler` for `signal` and return the previous action.
fn set_action(signal: libc::c_int, handler: libc::sighandler_t) -> io::Result<libc::sigaction>
{
    // SAFETY: a zeroed `sigaction` is a valid value; every field used is set below.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handler;
    action.sa_flags = libc::SA_RESTART;
    let mut previous = MaybeUninit::<libc::sigaction>::uninit();
    // SAFETY: both pointers refer to live `sigaction` values; `sigemptyset` only writes
    // the mask, and `sigaction` fills `previous` on success.
    unsafe {
        libc::sigemptyset(&raw mut action.sa_mask);
        if libc::sigaction(signal, &raw const action, previous.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(previous.assume_init())
    }
}

/// Whether this process ignores `signal`, as one started by `nohup` ignores `SIGHUP`.
///
/// # Errors
///
/// The OS error of `sigaction` (`signal` is not a signal number).
pub fn signal_is_ignored(signal: i32) -> io::Result<bool>
{
    let mut current = MaybeUninit::<libc::sigaction>::uninit();
    // SAFETY: a null new action only reads the current one, which `sigaction` writes to
    // `current` on success.
    let action = unsafe {
        if libc::sigaction(signal, std::ptr::null(), current.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        current.assume_init()
    };
    Ok(action.sa_sigaction == libc::SIG_IGN)
}

/// While alive, `SIGTSTP` (terminal Ctrl-Z) sets a flag instead of stopping the process.
///
/// Dropping it restores the action that was installed before. Only one should be alive
/// at a time: the flag is process-wide.
pub struct SuspendCatcher
{
    previous: libc::sigaction,
}

impl std::fmt::Debug for SuspendCatcher
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("SuspendCatcher").finish_non_exhaustive()
    }
}

impl SuspendCatcher
{
    /// Catch `SIGTSTP` from now on. A request from before this call is forgotten.
    ///
    /// # Errors
    ///
    /// The OS error of `sigaction`.
    pub fn install() -> io::Result<Self>
    {
        SUSPEND_REQUESTED.store(false, Ordering::SeqCst);
        let previous = set_action(libc::SIGTSTP, on_sigtstp as *const () as libc::sighandler_t)?;
        Ok(Self { previous })
    }

    /// Whether `SIGTSTP` arrived since [`install`](Self::install). The flag stays set.
    #[must_use]
    pub fn requested(&self) -> bool
    {
        SUSPEND_REQUESTED.load(Ordering::SeqCst)
    }
}

impl Drop for SuspendCatcher
{
    fn drop(&mut self)
    {
        // SAFETY: `previous` was filled by `sigaction` in `install`.
        unsafe {
            libc::sigaction(libc::SIGTSTP, &raw const self.previous, std::ptr::null_mut());
        }
    }
}

/// The last signal [`EndingSignals`] held back, 0 for none.
static ENDING_SIGNAL: AtomicI32 = AtomicI32::new(0);

/// The handler of [`EndingSignals`]: only an atomic store, which is async-signal-safe.
extern "C" fn on_ending_signal(signal: libc::c_int)
{
    ENDING_SIGNAL.store(signal, Ordering::SeqCst);
}

/// While alive, `SIGINT` and `SIGQUIT` (terminal Ctrl-C and Ctrl-\), `SIGTERM` and `SIGHUP`
/// are held back instead of ending the process, so it can end its helper processes first. A signal that was ignored
/// stays ignored.
///
/// Dropping it gives the signals their earlier actions back and sends a held one again. Only
/// one should be alive at a time: the record is process-wide.
pub struct EndingSignals
{
    previous: Vec<(libc::c_int, libc::sigaction)>,
}

impl std::fmt::Debug for EndingSignals
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("EndingSignals").finish_non_exhaustive()
    }
}

impl EndingSignals
{
    /// Hold the signals back from now on.
    ///
    /// # Errors
    ///
    /// The OS error of `sigaction`.
    pub fn hold() -> io::Result<Self>
    {
        ENDING_SIGNAL.store(0, Ordering::SeqCst);
        let mut held = Self { previous: Vec::new() };
        for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGHUP] {
            if !signal_is_ignored(signal)? {
                let previous = set_action(signal, on_ending_signal as *const () as libc::sighandler_t)?;
                held.previous.push((signal, previous));
            }
        }
        Ok(held)
    }

    /// Whether a signal is held back: end the helpers and drop this.
    #[must_use]
    pub fn arrived(&self) -> bool
    {
        ENDING_SIGNAL.load(Ordering::SeqCst) != 0
    }
}

impl Drop for EndingSignals
{
    fn drop(&mut self)
    {
        for (signal, previous) in &self.previous {
            // SAFETY: `previous` was filled by `sigaction` in `hold`.
            unsafe {
                libc::sigaction(*signal, &raw const *previous, std::ptr::null_mut());
            }
        }
        let signal = ENDING_SIGNAL.swap(0, Ordering::SeqCst);
        if signal != 0 {
            // SAFETY: `raise` takes a plain integer.
            unsafe { libc::raise(signal) };
        }
    }
}

/// Stop the caller's process group, as terminal Ctrl-Z would; returns once the group is
/// continued (`fg`, or `SIGCONT`).
///
/// The signal is `SIGSTOP`, not `SIGTSTP`: the kernel discards a `SIGTSTP` with the
/// default action sent to an orphaned process group (one whose session leader started
/// it directly, as a terminal emulator or a pty test does), while `SIGSTOP` always stops.
/// The shell sees the same stopped job either way.
///
/// # Errors
///
/// The OS error of `kill`.
pub fn suspend_process_group() -> io::Result<()>
{
    // SAFETY: `kill` takes plain integers; pid 0 names the caller's process group.
    if unsafe { libc::kill(0, libc::SIGSTOP) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Run `call` with `SIGTTOU` blocked in this thread: a process in a background group may
/// then change the terminal's foreground group and settings instead of being stopped.
fn without_sigttou<T>(call: impl FnOnce() -> T) -> T
{
    let mut blocked = MaybeUninit::<libc::sigset_t>::uninit();
    let mut previous = MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: the sets are initialised by `sigemptyset` before use, and
    // `pthread_sigmask` fills `previous` before it is restored.
    unsafe {
        libc::sigemptyset(blocked.as_mut_ptr());
        libc::sigaddset(blocked.as_mut_ptr(), libc::SIGTTOU);
        libc::pthread_sigmask(libc::SIG_BLOCK, blocked.as_ptr(), previous.as_mut_ptr());
    }
    let result = call();
    // SAFETY: `previous` was filled by the first `pthread_sigmask` call.
    unsafe {
        libc::pthread_sigmask(libc::SIG_SETMASK, previous.as_ptr(), std::ptr::null_mut());
    }
    result
}

/// Read the settings of terminal `fd`.
fn get_attributes(fd: libc::c_int) -> io::Result<libc::termios>
{
    let mut attributes = MaybeUninit::<libc::termios>::uninit();
    // SAFETY: `tcgetattr` fills `attributes` on success.
    unsafe {
        if libc::tcgetattr(fd, attributes.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(attributes.assume_init())
    }
}

/// Apply `attributes` to terminal `fd` once pending output is written.
fn set_attributes(fd: libc::c_int, attributes: &libc::termios) -> io::Result<()>
{
    // SAFETY: `attributes` is a valid `termios` read by `tcgetattr`.
    if without_sigttou(|| unsafe { libc::tcsetattr(fd, libc::TCSADRAIN, attributes) }) == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Make `group` the foreground process group of terminal `fd`.
fn set_foreground(fd: libc::c_int, group: libc::pid_t) -> io::Result<()>
{
    // SAFETY: `tcsetpgrp` takes plain integers.
    if without_sigttou(|| unsafe { libc::tcsetpgrp(fd, group) }) == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The controlling terminal on stdin, shared between the debugger and one program.
///
/// [`give`](Self::give) makes the program's group the foreground group and restores the
/// settings the program left at its last stop; [`take_back`](Self::take_back) saves the
/// program's settings and restores the debugger's group and the settings it had when
/// this value was created.
pub struct Foreground
{
    fd: libc::c_int,
    own_group: libc::pid_t,
    own_attributes: libc::termios,
    program_attributes: Option<libc::termios>,
}

impl std::fmt::Debug for Foreground
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("Foreground")
            .field("fd", &self.fd)
            .field("own_group", &self.own_group)
            .field("program_attributes_saved", &self.program_attributes.is_some())
            .finish_non_exhaustive()
    }
}

impl Foreground
{
    /// The terminal on stdin, whose foreground group must be the caller's.
    ///
    /// # Errors
    ///
    /// When stdin is not a terminal, or the caller is not its foreground group.
    pub fn new() -> io::Result<Self>
    {
        let fd = libc::STDIN_FILENO;
        let own_attributes = get_attributes(fd)?;
        // SAFETY: `getpgrp` and `tcgetpgrp` take and return plain integers.
        let (own_group, foreground) = unsafe { (libc::getpgrp(), libc::tcgetpgrp(fd)) };
        if foreground != own_group {
            return Err(io::Error::other("ferros is not the terminal's foreground job"));
        }
        Ok(Self {
            fd,
            own_group,
            own_attributes,
            program_attributes: None,
        })
    }

    /// Hand the terminal to `group`, with the settings the program had at its last stop.
    ///
    /// # Errors
    ///
    /// The OS error of `tcsetattr` or `tcsetpgrp`.
    pub fn give(&mut self, group: ProcessId) -> io::Result<()>
    {
        let group = libc::pid_t::try_from(group.raw()).map_err(|_| io::Error::other("process group out of range"))?;
        if let Some(attributes) = &self.program_attributes {
            set_attributes(self.fd, attributes)?;
        }
        set_foreground(self.fd, group)
    }

    /// Take the terminal back for the debugger, saving the program's settings.
    ///
    /// # Errors
    ///
    /// The OS error of `tcsetpgrp`, `tcgetattr` or `tcsetattr`.
    pub fn take_back(&mut self) -> io::Result<()>
    {
        set_foreground(self.fd, self.own_group)?;
        self.program_attributes = Some(get_attributes(self.fd)?);
        set_attributes(self.fd, &self.own_attributes)
    }
}

/// The settings of the terminal on stdin, to be put back later.
pub struct TerminalSettings(libc::termios);

impl std::fmt::Debug for TerminalSettings
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("TerminalSettings").finish_non_exhaustive()
    }
}

impl TerminalSettings
{
    /// The settings of the terminal on stdin now.
    ///
    /// # Errors
    ///
    /// When stdin is not a terminal.
    pub fn save() -> io::Result<Self>
    {
        get_attributes(libc::STDIN_FILENO).map(Self)
    }

    /// Put the saved settings back, if the caller's process group is the terminal's
    /// foreground job: a background job must not change the settings under the shell.
    ///
    /// # Errors
    ///
    /// The OS error of `tcsetattr` (the terminal hung up).
    pub fn restore(&self) -> io::Result<()>
    {
        // SAFETY: `getpgrp` and `tcgetpgrp` take and return plain integers.
        let foreground = unsafe { libc::getpgrp() == libc::tcgetpgrp(libc::STDIN_FILENO) };
        if foreground {
            // At once: draining would wait for a terminal that no longer reads.
            // SAFETY: the settings were read by `tcgetattr`.
            if without_sigttou(|| unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw const self.0) }) == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        } else {
            Ok(())
        }
    }
}

/// What [`wait_for_input`] saw on the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalInput
{
    /// Input is waiting to be read.
    Ready,
    /// Nothing arrived within the timeout (or a signal ended the wait early).
    Idle,
    /// The terminal hung up: every read returns end of file from now on.
    HungUp,
}

/// Wait up to `timeout` for the terminal on stdin to have input, and say whether it hung up.
///
/// A hung-up terminal is readable forever (each read returns end of file), so `poll` reports
/// it with `POLLHUP`; an error or invalid descriptor counts as hung up too.
///
/// # Errors
///
/// The OS error of `poll`, other than `EINTR` (reported as [`TerminalInput::Idle`]).
pub fn wait_for_input(timeout: Duration) -> io::Result<TerminalInput>
{
    let mut fds = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    let millis = libc::c_int::try_from(timeout.as_millis()).unwrap_or(libc::c_int::MAX);
    // SAFETY: `fds` is one live `pollfd`, and the count passed is 1.
    let ready = unsafe { libc::poll(&raw mut fds, 1, millis) };
    if ready < 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::Interrupted {
            Ok(TerminalInput::Idle)
        } else {
            Err(error)
        };
    }
    Ok(input_from(fds.revents))
}

/// The [`TerminalInput`] that `poll`'s `revents` for stdin mean.
fn input_from(revents: libc::c_short) -> TerminalInput
{
    if revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
        TerminalInput::HungUp
    } else if revents & libc::POLLIN != 0 {
        TerminalInput::Ready
    } else {
        TerminalInput::Idle
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn an_ignored_signal_is_told_from_one_with_its_default_action()
    {
        // `SIGINFO`'s default action is to do nothing, so changing it affects no other test.
        assert!(!signal_is_ignored(libc::SIGINFO).unwrap());
        let previous = set_action(libc::SIGINFO, libc::SIG_IGN).unwrap();
        assert!(signal_is_ignored(libc::SIGINFO).unwrap());
        set_action(libc::SIGINFO, previous.sa_sigaction).unwrap();
        assert!(signal_is_ignored(-1).is_err());
    }

    #[test]
    fn a_hang_up_wins_over_readable_and_nothing_is_idle()
    {
        assert_eq!(input_from(0), TerminalInput::Idle);
        assert_eq!(input_from(libc::POLLIN), TerminalInput::Ready);
        // A closed pty master reports both: readable (end of file) and hung up.
        assert_eq!(input_from(libc::POLLIN | libc::POLLHUP), TerminalInput::HungUp);
        assert_eq!(input_from(libc::POLLERR), TerminalInput::HungUp);
        assert_eq!(input_from(libc::POLLNVAL), TerminalInput::HungUp);
    }
}
