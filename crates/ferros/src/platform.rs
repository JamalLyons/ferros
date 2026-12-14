//! Selection of the backend, object format, terminal signals, job control, the TUI's
//! signal watcher and signal names for the host operating system.
//!
//! `ferros-core` holds no OS-specific code, so the CLI's OS-specific choices (entitlement
//! checks, trace recording, terminal signals, and job control) live here. Host session
//! and stdio-capture construction delegate to `ferros-sdk` (ADR 0002). This module is the
//! only place in the `ferros` CLI crate that switches on the target operating system.

use std::io;

use ferros_controller::StdioCapture;
use ferros_core::Session;

use crate::repl::TerminalSignals;
use crate::repl::jobs::JobControl;
use crate::tui::input::TerminalInput;
use crate::tui::signals::Signal;

/// Print one stderr line when this process lacks the debugger entitlement and is not
/// root. Launch, attach, `ferros rpc`, and `ferros dap` call this before `task_for_pid`.
///
/// An entitled process, root, and any operating system other than macOS print nothing,
/// so a binary the signing runner executed stays quiet and DAP/RPC stdout is untouched.
pub fn warn_if_missing_debugger_entitlement()
{
    #[cfg(target_os = "macos")]
    {
        if let Some(warning) = ferros_macos::entitlement::missing_debugger_entitlement_warning() {
            eprintln!("{warning}");
        }
    }
}

/// Environment variable that, when set to a non-empty path, wraps the platform backend in
/// [`ferros_core::backend::record::RecordingBackend`] and writes every backend call and
/// stop event as JSONL to that file. Only macOS records; elsewhere there is no backend to wrap.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "only macOS records"))]
pub const RECORD_TRACE_ENV: &str = "FERROS_RECORD_TRACE";

/// Create a [`Session`] for the current operating system: its backend and the object
/// format of its images.
///
/// - macOS: `ferros_macos::MacOSBackend` with `ferros_macos::MachOFormat`
/// - any other OS: not implemented yet, returns an error
///
/// When [`RECORD_TRACE_ENV`] (`FERROS_RECORD_TRACE`) is set to a non-empty path, the
/// backend is wrapped in [`ferros_core::backend::record::RecordingBackend`] writing to
/// that path.
///
/// # Errors
///
/// On macOS, returns the error from `MacOSBackend::new()`, or an I/O error if
/// `FERROS_RECORD_TRACE` is set and the trace file cannot be created. On any other OS,
/// returns `DebuggerError::Backend(BackendError::Unsupported(..))` naming the platform.
pub fn create_session() -> ferros_core::Result<Session>
{
    #[cfg(target_os = "macos")]
    {
        if let Some(path) = std::env::var_os(RECORD_TRACE_ENV).filter(|value| !value.is_empty()) {
            let backend = ferros_macos::MacOSBackend::new()?;
            let recording = ferros_core::backend::record::RecordingBackend::to_file(backend, &path)?;
            return Ok(Session::new(Box::new(recording), ferros_macos::MachOFormat::shared())
                .with_runtime(ferros_macos::MacOSRuntime::shared()));
        }
    }

    ferros_sdk::native_session()
}

/// The capture of a launched program's stdout and stderr for the current operating
/// system (`launch --capture-output`, and the JSON and DAP modes).
///
/// Delegates to [`ferros_sdk::native_stdio_capture`].
///
/// # Errors
///
/// On any OS without stdio capture support, returns an unsupported error naming the
/// platform.
pub fn stdio_capture() -> io::Result<Box<dyn StdioCapture>>
{
    ferros_sdk::native_stdio_capture()
}

/// Classify the current operating system's terminal signals for the command loop.
pub fn terminal_signals() -> TerminalSignals
{
    #[cfg(target_os = "macos")]
    {
        TerminalSignals {
            suppress_on_continue: &[2, 18], // SIGINT, SIGTSTP
            background_io: &[21, 22],       // SIGTTIN, SIGTTOU
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        TerminalSignals {
            suppress_on_continue: &[],
            background_io: &[],
        }
    }
}

/// Create the [`JobControl`] for the current operating system. With `give_terminal`, the
/// program's group gets the terminal foreground while it runs (`launch --terminal`).
/// Without a terminal on stdin there is no Ctrl-Z to catch, so nothing is done.
///
/// # Errors
///
/// With `give_terminal`: stdin is not a terminal, ferros is not its foreground job, or
/// the OS has no job control support in ferros yet.
pub fn job_control(give_terminal: bool, stdin_is_terminal: bool) -> io::Result<Box<dyn JobControl>>
{
    if !give_terminal && !stdin_is_terminal {
        return Ok(Box::new(crate::repl::jobs::NoJobControl));
    }

    #[cfg(target_os = "macos")]
    {
        let foreground = if give_terminal {
            Some(ferros_macos::terminal::Foreground::new()?)
        } else {
            None
        };
        Ok(Box::new(macos::Jobs {
            catcher: None,
            foreground,
            handed_over: false,
        }))
    }

    #[cfg(not(target_os = "macos"))]
    {
        if give_terminal {
            return Err(io::Error::other(format!(
                "--terminal is not supported on {}",
                std::env::consts::OS
            )));
        }
        Ok(Box::new(crate::repl::jobs::NoJobControl))
    }
}

/// The TUI's signal watcher: while alive, `SIGTERM`, `SIGHUP`, `SIGTSTP` and `SIGCONT` no
/// longer have their default action; each reaches `on_signal` on a watcher thread instead.
/// Dropping it ends and joins the thread.
pub struct SignalWatch
{
    #[cfg(target_os = "macos")]
    handle: signal_hook::iterator::Handle,
    #[cfg(target_os = "macos")]
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Start the TUI's [`SignalWatch`]: each `SIGTERM`, `SIGHUP`, `SIGTSTP` and `SIGCONT` is
/// passed to `on_signal` on a watcher thread. On an OS without support nothing is caught.
///
/// # Errors
///
/// A handler could not be installed or the thread could not be spawned.
pub fn watch_tui_signals(on_signal: impl Fn(Signal) + Send + 'static) -> io::Result<SignalWatch>
{
    #[cfg(target_os = "macos")]
    {
        use signal_hook::consts::{SIGCONT, SIGHUP, SIGTERM, SIGTSTP};

        let mut signals = signal_hook::iterator::Signals::new([SIGTERM, SIGHUP, SIGTSTP, SIGCONT])?;
        let handle = signals.handle();
        let thread = std::thread::Builder::new()
            .name("ferros-tui-signals".to_owned())
            .spawn(move || {
                // Ends when the handle is closed.
                for raw in signals.forever() {
                    let signal = match raw {
                        SIGTERM => Signal::Terminate,
                        SIGHUP => Signal::Hangup,
                        SIGTSTP => Signal::Suspend,
                        _ => Signal::Continue,
                    };
                    on_signal(signal);
                }
            });
        let thread = match thread {
            Ok(thread) => thread,
            Err(error) => {
                handle.close();
                return Err(error);
            }
        };
        Ok(SignalWatch {
            handle,
            thread: Some(thread),
        })
    }

    #[cfg(not(target_os = "macos"))]
    {
        drop(on_signal);
        Ok(SignalWatch {})
    }
}

impl Drop for SignalWatch
{
    fn drop(&mut self)
    {
        #[cfg(target_os = "macos")]
        {
            self.handle.close();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

/// Wait up to `timeout` for input on the terminal on stdin, for the TUI's input thread; a
/// hung-up terminal (its window closed) is [`TerminalInput::HungUp`]. An OS without the check
/// returns [`TerminalInput::Unknown`] at once.
///
/// # Errors
///
/// The OS could not wait on the terminal.
pub fn wait_for_terminal_input(timeout: std::time::Duration) -> io::Result<TerminalInput>
{
    #[cfg(target_os = "macos")]
    {
        use ferros_macos::terminal::{TerminalInput as Seen, wait_for_input};

        Ok(match wait_for_input(timeout)? {
            Seen::Ready => TerminalInput::Ready,
            Seen::Idle => TerminalInput::Idle,
            Seen::HungUp => TerminalInput::HungUp,
        })
    }

    #[cfg(not(target_os = "macos"))]
    {
        drop(timeout);
        Ok(TerminalInput::Unknown)
    }
}

/// Stop ferros's process group as terminal `Ctrl-Z` would (the TUI's `Ctrl-Z`, after the
/// terminal is restored); returns once it is continued (`fg`).
///
/// # Errors
///
/// The OS refused the signal, or the OS has no job control support in ferros yet.
pub fn suspend_self() -> io::Result<()>
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::terminal::suspend_process_group()
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err(io::Error::other(format!(
            "suspending is not supported on {}",
            std::env::consts::OS
        )))
    }
}

/// The host's name for signal `number` (`SIGSEGV` for 11 on macOS), for the TUI status bar;
/// `None` for a number the table does not hold, or on an OS without one.
#[must_use]
pub fn signal_name(number: i32) -> Option<&'static str>
{
    #[cfg(target_os = "macos")]
    {
        // `<sys/signal.h>` on Darwin.
        static NAMES: [&str; 31] = [
            "SIGHUP",
            "SIGINT",
            "SIGQUIT",
            "SIGILL",
            "SIGTRAP",
            "SIGABRT",
            "SIGEMT",
            "SIGFPE",
            "SIGKILL",
            "SIGBUS",
            "SIGSEGV",
            "SIGSYS",
            "SIGPIPE",
            "SIGALRM",
            "SIGTERM",
            "SIGURG",
            "SIGSTOP",
            "SIGTSTP",
            "SIGCONT",
            "SIGCHLD",
            "SIGTTIN",
            "SIGTTOU",
            "SIGIO",
            "SIGXCPU",
            "SIGXFSZ",
            "SIGVTALRM",
            "SIGPROF",
            "SIGWINCH",
            "SIGINFO",
            "SIGUSR1",
            "SIGUSR2",
        ];
        usize::try_from(number)
            .ok()
            .and_then(|number| number.checked_sub(1))
            .and_then(|index| NAMES.get(index))
            .copied()
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = number;
        None
    }
}

#[cfg(target_os = "macos")]
mod macos
{
    use std::io;

    use ferros_core::ProcessId;
    use ferros_macos::terminal::{Foreground, SuspendCatcher, suspend_process_group};

    use crate::repl::jobs::JobControl;

    /// `SIGTSTP` is caught while the program runs; the terminal is optionally handed over.
    pub struct Jobs
    {
        pub catcher: Option<SuspendCatcher>,
        pub foreground: Option<Foreground>,
        pub handed_over: bool,
    }

    impl JobControl for Jobs
    {
        fn program_runs(&mut self, group: Option<ProcessId>) -> io::Result<()>
        {
            self.catcher = Some(SuspendCatcher::install()?);
            if let (Some(foreground), Some(group)) = (&mut self.foreground, group) {
                foreground.give(group)?;
                self.handed_over = true;
            }
            Ok(())
        }

        fn suspend_requested(&self) -> bool
        {
            self.catcher.as_ref().is_some_and(SuspendCatcher::requested)
        }

        fn program_stopped(&mut self) -> io::Result<bool>
        {
            let requested = self.suspend_requested();
            // Restores the previous (default) SIGTSTP action.
            self.catcher = None;
            if std::mem::take(&mut self.handed_over)
                && let Some(foreground) = &mut self.foreground
            {
                foreground.take_back()?;
            }
            Ok(requested)
        }

        fn suspend(&mut self) -> io::Result<()>
        {
            suspend_process_group()
        }
    }
}
