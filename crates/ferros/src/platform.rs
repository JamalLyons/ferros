//! Selection of the backend, object format, terminal signals, job control, process
//! listing, the signal watchers and signal names for the host operating system.
//!
//! `ferros-core` holds no OS-specific code, so the CLI's OS-specific choices (entitlement
//! checks, trace recording, terminal signals, and job control) live here. Host session
//! and stdio-capture construction delegate to `ferros-sdk` (ADR 0002). This module is the
//! only place in the `ferros` CLI crate that switches on the target operating system.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Permission, session and launch ----`: the entitlement warning, `sign_self`,
//!   `slow_start_reminder`, `create_session`, `stdio_capture`, `pty_capture`, and the
//!   re-signed copies.
//! - `---- Terminal, job control and signals ----`: `terminal_signals`, `job_control`,
//!   `SignalWatch`, `restore_terminal`, `wait_for_terminal_input`, `suspend_self`.
//! - `---- Helper processes and program files ----`: `EndingSignals`, `start_helper`,
//!   `helper_has_ended`, `end_helper`, `has_symbol`.
//! - `---- Signal names ----`: `signal_name`, `parse_signal`.
//! - `---- Process list and report ----`: `list_processes` and its types, and the
//!   `ferros report` probes.
//! - `---- macOS job control ----`: `macos::Jobs`.
//! - `---- Tests ----`: unit tests.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::time::SystemTime;
use std::{fmt, io};

use ferros_controller::StdioCapture;
use ferros_core::report::{ReportCheck, SystemInfo, TargetInfo};
use ferros_core::{ProcessId, Session};

use crate::repl::TerminalSignals;
use crate::repl::jobs::JobControl;
use crate::tui::input::TerminalInput;
use crate::tui::signals::Signal;

// ---- Permission, session and launch ----

/// Print one stderr line when this process lacks the debugger entitlement and is not
/// root ([`missing_debugger_entitlement`]). `ferros dap` calls this before any `task_for_pid`.
pub fn warn_if_missing_debugger_entitlement()
{
    if let Some(warning) = missing_debugger_entitlement() {
        eprintln!("{warning}");
    }
}

/// The one-line warning when this process lacks the debugger entitlement and is not root.
/// Launch, attach, `ferros rpc`, and `ferros tui` say it (on stderr, or in the TUI's Console)
/// before `task_for_pid`.
///
/// An entitled process, root, and any operating system other than macOS get `None`, so a
/// binary the signing runner executed stays quiet and DAP/RPC stdout is untouched.
pub fn missing_debugger_entitlement() -> Option<String>
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::entitlement::missing_debugger_entitlement_warning()
    }

    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// What `ferros setup` did, for [`sign_self`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupOutcome
{
    /// The binary already carried the debugger entitlement; nothing changed.
    AlreadySigned(PathBuf),
    /// The binary was re-signed with the debugger entitlement.
    Signed(PathBuf),
}

/// Sign the running `ferros` executable with the debugger entitlement (`ferros setup`).
///
/// # Errors
///
/// The reason and its fix (a Homebrew install, an unwritable binary, a `codesign`
/// failure), or on an operating system other than macOS, that there is nothing to sign.
pub fn sign_self() -> Result<SetupOutcome, String>
{
    #[cfg(target_os = "macos")]
    {
        match ferros_macos::setup::sign_current_exe() {
            Ok(ferros_macos::setup::SetupOutcome::AlreadySigned(path)) => Ok(SetupOutcome::AlreadySigned(path)),
            Ok(ferros_macos::setup::SetupOutcome::Signed(path)) => Ok(SetupOutcome::Signed(path)),
            Err(error) => Err(error.to_string()),
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err(format!(
            "`ferros setup` signs the binary on macOS; {} needs no setup step",
            std::env::consts::OS
        ))
    }
}

/// The note printed when a launch or attach is still starting after
/// [`crate::slow_start::DELAY`]: macOS may be waiting on its Developer Tools Access dialog,
/// which can open behind another window. `None` on any operating system other than macOS.
#[allow(clippy::unnecessary_wraps, reason = "None on an operating system without that dialog")]
pub fn slow_start_reminder() -> Option<&'static str>
{
    #[cfg(target_os = "macos")]
    {
        Some(
            "note: still waiting for macOS to allow debugging; look for a Developer Tools Access dialog (it may be behind \
             another window), or press Ctrl-C and run `ferros report`",
        )
    }

    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Whether a refused launch may be fixed by `ferros launch --resign`.
///
/// `false` when ferros itself lacks the debugger entitlement, or when macOS needs an
/// authorization dialog it cannot show (no graphic session, as over SSH): re-signing the
/// target helps neither. `true` on any operating system other than macOS.
pub fn resign_hint_applies() -> bool
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::entitlement::resign_hint_applies()
    }

    #[cfg(not(target_os = "macos"))]
    {
        true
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

/// The capture that runs a launched program on a pseudo-terminal of its own, so the TUI's
/// Output pane can type into it (`launch --tui --stdin tty`): its stdin, stdout and stderr
/// are the terminal, and `Requester::write_input` writes what it reads.
///
/// # Errors
///
/// On any OS without pseudo-terminal capture, returns an unsupported error naming the
/// platform.
#[allow(
    clippy::unnecessary_wraps,
    reason = "fails on an operating system without pseudo-terminal capture"
)]
pub fn pty_capture() -> io::Result<Box<dyn StdioCapture>>
{
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(ferros_macos::PtyCapture::new()))
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "a pseudo-terminal for the program is not supported on {}",
                std::env::consts::OS
            ),
        ))
    }
}

/// Environment variable naming the directory `launch --resign` keeps its re-signed copies in
/// (default: `ferros-resign` under the per-user temporary directory).
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "only macOS re-signs"))]
pub const RESIGN_DIR_ENV: &str = "FERROS_RESIGN_DIR";

/// Directory where `launch --resign` stores re-signed copies on this host, when supported.
#[allow(
    clippy::unnecessary_wraps,
    reason = "returns None on operating systems without re-signing support"
)]
#[must_use]
pub fn resign_cache_directory() -> Option<PathBuf>
{
    #[cfg(target_os = "macos")]
    {
        Some(
            std::env::var_os(RESIGN_DIR_ENV)
                .filter(|value| !value.is_empty())
                .map_or_else(ferros_macos::resign::default_cache_directory, PathBuf::from),
        )
    }

    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Directory where companion DWARF / debuginfo files are cached on this host.
#[must_use]
pub fn debuginfo_cache_directory() -> PathBuf
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::DebugInfoOptions::default().cache_directory
    }

    #[cfg(not(target_os = "macos"))]
    {
        ferros_utils::cache_directory().join("debuginfo")
    }
}

/// Whether `path` resolves to an existing regular executable file on this host.
#[must_use]
pub fn is_executable_file(path: &Path) -> bool
{
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// A copy of `program` the debugger may control, for `launch --resign`: on macOS a copy
/// ad-hoc signed with only `com.apple.security.get-task-allow`
/// (`ferros_macos::resign::resigned_copy`), kept in [`RESIGN_DIR_ENV`] or the default
/// cache directory. `program` is never modified.
///
/// # Errors
///
/// The copy or its signing failed, or the operating system has no re-signing support.
pub fn resigned_copy(program: &Path) -> io::Result<PathBuf>
{
    #[cfg(target_os = "macos")]
    {
        let cache = resign_cache_directory().unwrap_or_else(ferros_macos::resign::default_cache_directory);
        ferros_macos::resign::resigned_copy(program, &cache)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = program;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("--resign is not supported on {}", std::env::consts::OS),
        ))
    }
}

// ---- Terminal, job control and signals ----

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

/// A signal watcher: while alive, the signals it was started for no longer have their
/// default action; each reaches a callback on a watcher thread instead. Dropping it ends and
/// joins the thread.
pub struct SignalWatch
{
    #[cfg(target_os = "macos")]
    handle: signal_hook::iterator::Handle,
    #[cfg(target_os = "macos")]
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Pass each of `signals` to `on_signal` on a thread called `name`.
#[cfg(target_os = "macos")]
fn watch_signals(name: &str, signals: &[i32], on_signal: impl Fn(i32) + Send + 'static) -> io::Result<SignalWatch>
{
    let mut signals = signal_hook::iterator::Signals::new(signals)?;
    let handle = signals.handle();
    let thread = std::thread::Builder::new().name(name.to_owned()).spawn(move || {
        // Ends when the handle is closed.
        for signal in signals.forever() {
            on_signal(signal);
        }
    });
    match thread {
        Ok(thread) => Ok(SignalWatch {
            handle,
            thread: Some(thread),
        }),
        Err(error) => {
            handle.close();
            Err(error)
        }
    }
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

        watch_signals("ferros-tui-signals", &[SIGTERM, SIGHUP, SIGTSTP, SIGCONT], move |raw| {
            on_signal(match raw {
                SIGTERM => Signal::Terminate,
                SIGHUP => Signal::Hangup,
                SIGTSTP => Signal::Suspend,
                _ => Signal::Continue,
            });
        })
    }

    #[cfg(not(target_os = "macos"))]
    {
        drop(on_signal);
        Ok(SignalWatch {})
    }
}

/// Start the [`SignalWatch`] of the front ends without a terminal UI
/// ([`crate::termination`]): `SIGTERM` and `SIGHUP` are passed to `on_signal` by number, on a
/// watcher thread. A signal ferros was started with ignored (`nohup`) stays ignored. The
/// terminal's settings are kept for [`restore_terminal`]. On an OS without support nothing is
/// caught.
///
/// # Errors
///
/// A handler could not be installed or the thread could not be spawned.
pub fn watch_termination_signals(on_signal: impl Fn(i32) + Send + 'static) -> io::Result<SignalWatch>
{
    #[cfg(target_os = "macos")]
    {
        use ferros_macos::terminal::{TerminalSettings, signal_is_ignored};
        use signal_hook::consts::{SIGHUP, SIGTERM};

        // Before the line editor takes the terminal; an error means stdin is not one.
        if let Ok(settings) = TerminalSettings::save() {
            let _ = macos::TERMINAL.set(settings);
        }
        let mut signals = Vec::new();
        for signal in [SIGTERM, SIGHUP] {
            if !signal_is_ignored(signal)? {
                signals.push(signal);
            }
        }
        watch_signals("ferros-signals", &signals, on_signal)
    }

    #[cfg(not(target_os = "macos"))]
    {
        drop(on_signal);
        Ok(SignalWatch {})
    }
}

/// Put the terminal on stdin back as [`watch_termination_signals`] found it, when ferros is
/// its foreground job. A terminal that is gone is left alone.
pub fn restore_terminal()
{
    #[cfg(target_os = "macos")]
    if let Some(settings) = macos::TERMINAL.get() {
        let _ = settings.restore();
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

// ---- Helper processes and program files ----

/// Holds back the signals that end ferros (Ctrl-C, Ctrl-\, `SIGTERM`, `SIGHUP`) while helper
/// processes run that must be ended first ([`EndingSignals::arrived`]). Dropping it lets a
/// held signal end ferros. On an OS without support nothing is held back.
pub struct EndingSignals
{
    #[cfg(target_os = "macos")]
    held: Option<ferros_macos::terminal::EndingSignals>,
}

impl EndingSignals
{
    /// Hold the signals back from now on.
    pub fn hold() -> Self
    {
        Self {
            #[cfg(target_os = "macos")]
            held: ferros_macos::terminal::EndingSignals::hold()
                .inspect_err(|error| ferros_utils::warn!("cannot hold back the signals that end ferros: {error}"))
                .ok(),
        }
    }

    /// Whether ferros was told to end.
    #[allow(clippy::unused_self, reason = "held back only on macOS")]
    pub fn arrived(&self) -> bool
    {
        #[cfg(target_os = "macos")]
        {
            self.held.as_ref().is_some_and(ferros_macos::terminal::EndingSignals::arrived)
        }

        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }
}

/// Start `command` in a process group of its own, in the background of the terminal:
/// [`end_helper`] then reaches the processes it starts too, and Ctrl-C does not.
///
/// # Errors
///
/// The program could not be started.
pub fn start_helper(command: &mut Command) -> io::Result<Child>
{
    #[cfg(target_os = "macos")]
    std::os::unix::process::CommandExt::process_group(command, 0);
    command.spawn()
}

/// Whether `helper` has ended. Its status is left for [`end_helper`], so its process group
/// keeps its number until then.
///
/// # Errors
///
/// The OS could not tell.
pub fn helper_has_ended(helper: &mut Child) -> io::Result<bool>
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::processes::child_has_ended(ProcessId::new(helper.id()))
    }

    #[cfg(not(target_os = "macos"))]
    {
        helper.try_wait().map(|status| status.is_some())
    }
}

/// End `helper`, if it still runs, and every process left in the group [`start_helper`] gave
/// it, and collect its status. `helper` must not have been waited for.
///
/// # Errors
///
/// The status could not be collected.
pub fn end_helper(helper: &mut Child) -> io::Result<ExitStatus>
{
    #[cfg(target_os = "macos")]
    {
        // An error means that only the helper itself is left, and it has ended.
        let _ = ferros_macos::processes::kill_process_group(ProcessId::new(helper.id()));
    }
    let _ = helper.kill();
    helper.wait()
}

/// Whether the program file `path` has a symbol whose name `wanted` accepts.
///
/// # Errors
///
/// The file could not be read as a program, or the OS has no support for it in ferros yet.
pub fn has_symbol(path: &Path, wanted: impl Fn(&str) -> bool) -> io::Result<bool>
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::programs::has_symbol(path, wanted)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, wanted);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("reading a program's symbols is not supported on {}", std::env::consts::OS),
        ))
    }
}

// ---- Signal names ----

/// The host's signal names, by number from 1. `<sys/signal.h>` on Darwin.
#[cfg(target_os = "macos")]
static SIGNAL_NAMES: &[&str] = &[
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

/// The host's signal names, by number from 1. Linux on arm64 and x86-64 (`signal(7)`).
#[cfg(target_os = "linux")]
static SIGNAL_NAMES: &[&str] = &[
    "SIGHUP",
    "SIGINT",
    "SIGQUIT",
    "SIGILL",
    "SIGTRAP",
    "SIGABRT",
    "SIGBUS",
    "SIGFPE",
    "SIGKILL",
    "SIGUSR1",
    "SIGSEGV",
    "SIGUSR2",
    "SIGPIPE",
    "SIGALRM",
    "SIGTERM",
    "SIGSTKFLT",
    "SIGCHLD",
    "SIGCONT",
    "SIGSTOP",
    "SIGTSTP",
    "SIGTTIN",
    "SIGTTOU",
    "SIGURG",
    "SIGXCPU",
    "SIGXFSZ",
    "SIGVTALRM",
    "SIGPROF",
    "SIGWINCH",
    "SIGIO",
    "SIGPWR",
    "SIGSYS",
];

/// The host's signal names: none known for this operating system.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
static SIGNAL_NAMES: &[&str] = &[];

/// The host's name for signal `number` (`SIGSEGV` for 11 on macOS); `None` for a number the
/// table does not hold, or on an OS without one.
#[must_use]
pub fn signal_name(number: i32) -> Option<&'static str>
{
    usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| SIGNAL_NAMES.get(index))
        .copied()
}

/// The host's number for the signal `text` names: `SIGCHLD`, `CHLD` (any case) or its
/// number.
///
/// # Errors
///
/// A message for the user when no signal has that name or number.
pub fn parse_signal(text: &str) -> Result<i32, String>
{
    let upper = text.to_ascii_uppercase();
    let short = upper.strip_prefix("SIG").unwrap_or(&upper);
    (1..)
        .zip(SIGNAL_NAMES)
        .find(|(number, name)| name.strip_prefix("SIG") == Some(short) || text.parse() == Ok(*number))
        .map(|(number, _)| number)
        .ok_or_else(|| format!("unknown signal '{text}': use a name such as SIGCHLD, or its number"))
}

// ---- Process list and report ----

/// Whether the current user can attach to a process, or why attaching is blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attachability
{
    /// The process appears attachable by the current user.
    Attachable,
    /// Attaching is blocked for the given reason.
    NotAttachable(NotAttachableReason),
}

impl Attachability
{
    /// Returns `true` when the process appears attachable by the current user.
    #[must_use]
    pub const fn is_attachable(self) -> bool
    {
        matches!(self, Self::Attachable)
    }
}

/// Why a process cannot be attached to by the current user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAttachableReason
{
    /// The process is the debugger itself.
    CurrentProcess,
    /// Owned by a different user while the debugger is not running as root.
    DifferentUser,
    /// Protected by OS security policy (for example SIP or hardened runtime on macOS).
    SystemProtected,
    /// Already being traced by another debugger.
    AlreadyTraced,
    /// Running under an architecture this backend does not support.
    UnsupportedArchitecture,
}

impl fmt::Display for NotAttachableReason
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        let label = match self {
            Self::CurrentProcess => "current process",
            Self::DifferentUser => "different user",
            Self::SystemProtected => "system protected",
            Self::AlreadyTraced => "already traced",
            Self::UnsupportedArchitecture => "unsupported architecture",
        };
        f.write_str(label)
    }
}

/// Information about one running process returned by [`list_processes`].
#[allow(
    clippy::large_stack_arrays,
    reason = "derive(Debug) on a 7-field struct builds a temporary field array"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessEntry
{
    /// Process identifier.
    pub pid: ProcessId,
    /// Display name (executable filename when known, otherwise kernel short name).
    pub name: String,
    /// Full path to the process executable, when reported by the OS.
    pub path: Option<PathBuf>,
    /// Effective user owning the process (username when resolvable, otherwise numeric UID).
    pub user: String,
    /// Effective UID of the process.
    pub uid: u32,
    /// Wall-clock time when the process started, when reported by the OS.
    pub start_time: Option<SystemTime>,
    /// Whether the current user can attach to this process, or why not.
    pub attachability: Attachability,
}

/// List running processes on the host operating system, marking processes the current
/// user cannot attach to rather than silently hiding them.
///
/// # Errors
///
/// The OS refused to enumerate processes, or process listing is not implemented for the
/// current operating system.
pub fn list_processes() -> io::Result<Vec<ProcessEntry>>
{
    #[cfg(target_os = "macos")]
    {
        use ferros_macos::processes::{Attachability as MacAttachability, NotAttachableReason as MacReason};

        let entries = ferros_macos::processes::list_processes()?;
        Ok(entries
            .into_iter()
            .map(|entry| ProcessEntry {
                pid: entry.pid,
                name: entry.name,
                path: entry.path,
                user: entry.user,
                uid: entry.uid,
                start_time: entry.start_time,
                attachability: match entry.attachability {
                    MacAttachability::Attachable => Attachability::Attachable,
                    MacAttachability::NotAttachable(reason) => Attachability::NotAttachable(match reason {
                        MacReason::CurrentProcess => NotAttachableReason::CurrentProcess,
                        MacReason::DifferentUser => NotAttachableReason::DifferentUser,
                        MacReason::SystemProtected => NotAttachableReason::SystemProtected,
                        MacReason::AlreadyTraced => NotAttachableReason::AlreadyTraced,
                        MacReason::UnsupportedArchitecture => NotAttachableReason::UnsupportedArchitecture,
                    }),
                },
            })
            .collect())
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err(io::Error::other(format!(
            "process listing is not supported on {}",
            std::env::consts::OS
        )))
    }
}

/// Collect host operating system and hardware facts for `ferros report`.
#[must_use]
pub fn probe_report_system() -> SystemInfo
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::report::probe_system()
    }

    #[cfg(not(target_os = "macos"))]
    {
        SystemInfo {
            os: std::env::consts::OS.to_owned(),
            os_version: None,
            os_build: None,
            arch: std::env::consts::ARCH.to_owned(),
            cpu: None,
            rosetta: None,
            cpus: std::thread::available_parallelism()
                .ok()
                .and_then(|n| u32::try_from(n.get()).ok()),
            memory_mib: None,
        }
    }
}

/// Probe platform developer tools version for `ferros report`, when available.
#[must_use]
pub fn probe_report_developer_tools() -> Option<String>
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::report::probe_developer_tools()
    }

    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Collect platform permission and environment checks for `ferros report`.
#[must_use]
pub fn probe_report_checks() -> Vec<ReportCheck>
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::report::probe_checks()
    }

    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// Inspect a target executable for `ferros report --target <BINARY>`.
#[must_use]
pub fn inspect_report_target(path: &Path) -> TargetInfo
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::report::inspect_target(path)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let mut info = TargetInfo::unknown(path.display().to_string());
        info.exists = path.try_exists().ok();
        info
    }
}

// ---- macOS job control ----

#[cfg(target_os = "macos")]
mod macos
{
    use std::io;
    use std::sync::OnceLock;

    use ferros_core::ProcessId;
    use ferros_macos::terminal::{Foreground, SuspendCatcher, TerminalSettings, suspend_process_group};

    use crate::repl::jobs::JobControl;

    /// The terminal's settings when ferros started, for [`restore_terminal`](super::restore_terminal).
    pub static TERMINAL: OnceLock<TerminalSettings> = OnceLock::new();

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

// ---- Tests ----

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn attachability_helpers_and_reason_labels()
    {
        assert!(Attachability::Attachable.is_attachable());
        assert!(!Attachability::NotAttachable(NotAttachableReason::SystemProtected).is_attachable());
        assert_eq!(NotAttachableReason::CurrentProcess.to_string(), "current process");
        assert_eq!(NotAttachableReason::DifferentUser.to_string(), "different user");
        assert_eq!(NotAttachableReason::SystemProtected.to_string(), "system protected");
        assert_eq!(NotAttachableReason::AlreadyTraced.to_string(), "already traced");
        assert_eq!(
            NotAttachableReason::UnsupportedArchitecture.to_string(),
            "unsupported architecture"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn list_processes_includes_self_and_launchd()
    {
        let processes = list_processes().expect("list_processes");
        let self_pid = ProcessId::new(std::process::id());
        let self_entry = processes
            .iter()
            .find(|entry| entry.pid == self_pid)
            .expect("current process should appear in list");
        assert_eq!(
            self_entry.attachability,
            Attachability::NotAttachable(NotAttachableReason::CurrentProcess)
        );

        let launchd = processes
            .iter()
            .find(|entry| entry.pid == ProcessId::new(1))
            .expect("PID 1 should appear in list");
        assert_eq!(
            launchd.attachability,
            Attachability::NotAttachable(NotAttachableReason::SystemProtected)
        );
    }
}
