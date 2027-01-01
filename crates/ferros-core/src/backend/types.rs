//! Data types passed across the [`Backend`](super::Backend) boundary.
//!
//! None of these types contain an operating-system handle; they describe
//! launches, resumes, stops and loaded images in portable terms.

use std::path::PathBuf;

use crate::types::{Address, BuildIdentity, ThreadId};

/// Why a running target stopped, as reported by [`Backend::wait`](super::Backend::wait).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopEvent
{
    /// A thread executed a software trap instruction.
    ///
    /// `pc` is the raw program counter the operating system reported, not adjusted.
    /// The engine maps it to the trap address with
    /// [`Arch::pc_after_trap`](crate::arch::Arch::pc_after_trap).
    Breakpoint
    {
        /// Thread that executed the trap.
        thread: ThreadId,
        /// Program counter exactly as reported by the operating system.
        pc: Address,
    },

    /// A thread entered the target runtime's panic entry while break-on-panic was enabled.
    ///
    /// `pc` is the trap address at the panic entry (already mapped with
    /// [`Arch::pc_after_trap`](crate::arch::Arch::pc_after_trap)). `message` is the panic
    /// message decoded from the payload when debug information allowed it, or `None` for
    /// non-string payloads or when decoding was not possible.
    Panic
    {
        /// Thread that panicked.
        thread: ThreadId,
        /// Trap address at the panic entry.
        pc: Address,
        /// Decoded panic message, when available.
        message: Option<String>,
    },

    /// A thread passed an error up with `?` while the session was set to stop there
    /// ([`Session::set_error_catch`](crate::Session::set_error_catch)). Never from a backend.
    ///
    /// The thread is at the start of `Result::from_residual`, which `?` calls for an `Err`
    /// only. [`Session::error_propagation`](crate::Session::error_propagation) says more.
    ErrorPropagated
    {
        /// Thread that passed the error up.
        thread: ThreadId,
        /// Address it stopped at (already mapped with
        /// [`Arch::pc_after_trap`](crate::arch::Arch::pc_after_trap)).
        pc: Address,
        /// The error as text, or `None` when the debug information does not say where it is.
        error: Option<String>,
    },

    /// A single-step requested with [`ThreadAction::Step`] completed.
    SingleStep
    {
        /// Thread that completed the step.
        thread: ThreadId,
    },

    /// A hardware watchpoint (see [`Backend::set_watchpoints`](super::Backend::set_watchpoints))
    /// caught a data access.
    ///
    /// From a backend, `address` is the data address the hardware reported and the access
    /// has not happened yet: the thread's pc is at the accessing instruction, and resuming
    /// it with the watchpoint still set stops it there again. The engine executes that
    /// instruction with its watchpoints cleared before it reports the stop, so its callers
    /// see the access done, the pc after it, and `address` the start of the watched value.
    Watchpoint
    {
        /// Thread that made the access.
        thread: ThreadId,
        /// Data address of the access (backend) or of the watched value (session).
        address: Address,
    },

    /// A signal is about to be delivered to the target, which is stopped.
    ///
    /// The backend holds the signal back instead of delivering it. The engine decides
    /// whether the program sees it: see [`ResumeRequest::signals`].
    Signal
    {
        /// Thread that will receive the signal. For a signal sent to the whole process
        /// this is the thread the OS picked to take it.
        thread: ThreadId,
        /// Signal number.
        signal: i32,
    },

    /// A thread raised a synchronous fault, such as a bad memory access.
    ///
    /// No signal is held for a fault, so a forwarding resume has nothing to deliver for
    /// it: the thread continues and, unless something changed, retries the faulting
    /// instruction and stops again at the same pc.
    Fault
    {
        /// Thread that faulted.
        thread: ThreadId,
        /// Portable category of the fault. Callers match on this, not on `detail`.
        kind: FaultKind,
        /// The operating system's raw description, for logs and diagnostics.
        detail: String,
        /// The address the program tried to use, for a
        /// [`MemoryAccess`](FaultKind::MemoryAccess) fault when the hardware reported one.
        /// This is not the address of the code that did it, which is the thread's pc.
        address: Option<Address>,
        /// What was wrong with the access to `address`, when the operating system said.
        cause: Option<FaultCause>,
        /// The thread ran out of stack: `address` is in the guard area of this thread's own
        /// stack and the thread was extending the stack there. `false` when the platform
        /// cannot tell.
        stack_overflow: bool,
    },

    /// The target stopped because [`Backend::interrupt`](super::Backend::interrupt) was called.
    Interrupted
    {
        /// Thread chosen to report the stop, if any.
        thread: Option<ThreadId>,
    },

    /// The process replaced its program (`exec`) and is stopped before the new program's
    /// first instruction, or soon after when it hid the `exec` from the operating system's
    /// debugging support.
    ///
    /// The process keeps its pid. Everything else is new: threads, memory, loaded images
    /// and debug registers, so nothing planted in or read from the old program may be used
    /// again. A failed `exec` changes nothing and is not reported.
    Exec
    {
        /// The new program's only thread.
        thread: ThreadId,
        /// Path of the new program, when the operating system can name it.
        program: Option<PathBuf>,
    },

    /// The process exited normally. Terminal: the backend is back in the no-process state.
    Exited
    {
        /// Exit status.
        code: i32,
    },

    /// The process was terminated by a signal. Terminal: the backend is back in the
    /// no-process state.
    Killed
    {
        /// Signal that terminated the process.
        signal: i32,
        /// Why, when the platform knows more than the signal says.
        detail: Option<String>,
    },

    /// Any other stop, carrying the operating system's raw reason as text.
    Other
    {
        /// Thread the stop relates to, if any.
        thread: Option<ThreadId>,
        /// Raw OS reason, for display and diagnostics.
        reason: String,
    },
}

impl StopEvent
{
    /// Thread associated with this stop, if any.
    #[must_use]
    pub fn thread(&self) -> Option<ThreadId>
    {
        match self {
            Self::Breakpoint { thread, .. }
            | Self::Panic { thread, .. }
            | Self::ErrorPropagated { thread, .. }
            | Self::SingleStep { thread }
            | Self::Watchpoint { thread, .. }
            | Self::Signal { thread, .. }
            | Self::Exec { thread, .. }
            | Self::Fault { thread, .. } => Some(*thread),
            Self::Interrupted { thread } | Self::Other { thread, .. } => *thread,
            Self::Exited { .. } | Self::Killed { .. } => None,
        }
    }

    /// A process ended by `signal`, with nothing more to say about it.
    #[must_use]
    pub fn killed(signal: i32) -> Self
    {
        Self::Killed { signal, detail: None }
    }

    /// The signal a forwarding resume would deliver for this stop: `Some` only for
    /// [`Signal`](Self::Signal). A [`Fault`](Self::Fault) holds no signal and returns `None`.
    #[must_use]
    pub fn deliverable_signal(&self) -> Option<(ThreadId, i32)>
    {
        match *self {
            Self::Signal { thread, signal } => Some((thread, signal)),
            _ => None,
        }
    }

    /// Whether the process no longer exists after this event ([`Exited`](Self::Exited)
    /// or [`Killed`](Self::Killed)).
    #[must_use]
    pub fn is_terminal(&self) -> bool
    {
        matches!(self, Self::Exited { .. } | Self::Killed { .. })
    }
}

/// Portable category of a [`StopEvent::Fault`].
///
/// A platform adapter maps its native fault reasons onto these; the category carries no
/// native exception code or signal number.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultKind
{
    /// An access to memory that is unmapped or lacks the needed permission.
    MemoryAccess,
    /// An instruction the processor cannot execute.
    IllegalInstruction,
    /// An arithmetic fault, such as an integer division by zero where it traps.
    Arithmetic,
    /// A synchronous fault the adapter does not classify further.
    Other,
}

/// Why the access of a [`MemoryAccess`](FaultKind::MemoryAccess) fault failed.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultCause
{
    /// There is no memory at the address.
    Unmapped,
    /// There is memory, but not for this kind of access: a write to read-only memory, code
    /// run from data, or any access to a protected page.
    NotPermitted,
    /// The instruction needs an aligned address and this one is not. The memory itself may be
    /// fine.
    Misaligned,
}

impl std::fmt::Display for FaultKind
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.write_str(match self {
            Self::MemoryAccess => "memory access fault",
            Self::IllegalInstruction => "illegal instruction",
            Self::Arithmetic => "arithmetic fault",
            Self::Other => "fault",
        })
    }
}

/// Which data accesses a hardware watchpoint stops on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WatchAccess
{
    /// Reads (loads) only.
    Read,
    /// Writes (stores) only.
    #[default]
    Write,
    /// Reads and writes.
    ReadWrite,
}

impl WatchAccess
{
    /// The word the CLI uses for this access: `read`, `write` or `access`.
    #[must_use]
    pub fn as_str(self) -> &'static str
    {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::ReadWrite => "access",
        }
    }
}

impl std::fmt::Display for WatchAccess
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for WatchAccess
{
    type Err = String;

    /// `read`, `write`, or `access` (also `r`, `w`, `rw` and `readwrite`).
    fn from_str(text: &str) -> Result<Self, Self::Err>
    {
        match text {
            "read" | "r" => Ok(Self::Read),
            "write" | "w" => Ok(Self::Write),
            "access" | "rw" | "readwrite" => Ok(Self::ReadWrite),
            other => Err(format!("unknown watch access `{other}`: expected read, write or access")),
        }
    }
}

/// One hardware watchpoint a backend programs into the target's debug registers (see
/// [`Backend::set_watchpoints`](super::Backend::set_watchpoints)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HardwareWatchpoint
{
    /// First byte watched.
    pub address: Address,
    /// Number of bytes watched, at least 1.
    pub len: u8,
    /// Which accesses stop.
    pub access: WatchAccess,
}

/// Where one standard stream of a launched program is connected.
///
/// To capture output, the caller creates a pipe or pseudo-terminal it owns and passes
/// a path ([`StdioSpec::Path`]) or open descriptor ([`StdioSpec::Descriptor`]) for it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum StdioSpec
{
    /// Share the debugger's own stream.
    #[default]
    Inherit,
    /// Connect the stream to the null device.
    Null,
    /// Open the file, pipe or pty at this path for the stream.
    Path(PathBuf),
    /// Duplicate an already-open descriptor from the debugger onto the stream.
    ///
    /// The number's meaning is defined by the platform backend that launches the
    /// program. The spec does not own the descriptor: whoever builds it keeps it open
    /// until the launch returns.
    Descriptor(i32),
}

/// Environment of a launched program.
///
/// The program starts with the debugger's environment if `inherit` is true, or an
/// empty one otherwise; `vars` are then applied in order as additions or overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment
{
    /// Start from the debugger's environment (`true`) or an empty one (`false`).
    pub inherit: bool,
    /// Variables to set, applied in order after the base environment.
    pub vars: Vec<(String, String)>,
}

impl Default for Environment
{
    fn default() -> Self
    {
        Self {
            inherit: true,
            vars: Vec::new(),
        }
    }
}

/// Process-group placement of a launched program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessGroup
{
    /// Create a group whose ID is the new process's ID (`setpgid(0, 0)`).
    New,
    /// Create a session and a group, both led by the new process (`setsid()`). It has
    /// no controlling terminal, unless its stdin is a terminal named by
    /// [`StdioSpec::Path`]: the platform then makes that terminal its controlling
    /// terminal, so its signal keys signal the program, unless another session already
    /// controls it. Its group stays the same when the debugger exits, so a
    /// program left stopped is not sent the hangup a group with a stopped member gets
    /// when it loses its last parent outside the group in the same session. The other
    /// side: its own `SIGTSTP`, `SIGTTIN` and `SIGTTOU` at their default action are
    /// discarded, as for any group with no such parent.
    NewSession,
}

/// Description of a program to start with [`Backend::launch`](super::Backend::launch).
///
/// ```
/// use ferros_core::backend::{LaunchSpec, StdioSpec};
///
/// let spec = LaunchSpec::new("/bin/echo")
///     .arg("hello")
///     .env("LANG", "C")
///     .stdout(StdioSpec::Null);
/// assert_eq!(spec.args, vec!["hello".to_string()]);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec
{
    /// Path of the program to execute.
    pub program: PathBuf,
    /// Arguments, excluding argv\[0\] (the backend passes `program` as argv\[0\]).
    pub args: Vec<String>,
    /// Environment of the new process.
    pub env: Environment,
    /// Working directory; `None` uses the debugger's current directory.
    pub cwd: Option<PathBuf>,
    /// Process-group placement; `None` inherits the debugger's group.
    pub process_group: Option<ProcessGroup>,
    /// Standard input.
    pub stdin: StdioSpec,
    /// Standard output.
    pub stdout: StdioSpec,
    /// Standard error.
    pub stderr: StdioSpec,
}

impl LaunchSpec
{
    /// Launch `program` with no arguments, the inherited environment and directory,
    /// and inherited standard streams.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self
    {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: Environment::default(),
            cwd: None,
            process_group: None,
            stdin: StdioSpec::Inherit,
            stdout: StdioSpec::Inherit,
            stderr: StdioSpec::Inherit,
        }
    }

    /// Append one argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self
    {
        self.args.push(arg.into());
        self
    }

    /// Append several arguments.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Replace the whole environment description.
    #[must_use]
    pub fn environment(mut self, env: Environment) -> Self
    {
        self.env = env;
        self
    }

    /// Choose whether the debugger's environment is inherited.
    #[must_use]
    pub fn inherit_env(mut self, inherit: bool) -> Self
    {
        self.env.inherit = inherit;
        self
    }

    /// Add or override one environment variable.
    #[must_use]
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self
    {
        self.env.vars.push((key.into(), value.into()));
        self
    }

    /// Set the working directory.
    #[must_use]
    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self
    {
        self.cwd = Some(cwd.into());
        self
    }

    /// Set the process-group placement.
    #[must_use]
    pub fn process_group(mut self, process_group: ProcessGroup) -> Self
    {
        self.process_group = Some(process_group);
        self
    }

    /// Set standard input.
    #[must_use]
    pub fn stdin(mut self, stdin: StdioSpec) -> Self
    {
        self.stdin = stdin;
        self
    }

    /// Set standard output.
    #[must_use]
    pub fn stdout(mut self, stdout: StdioSpec) -> Self
    {
        self.stdout = stdout;
        self
    }

    /// Set standard error.
    #[must_use]
    pub fn stderr(mut self, stderr: StdioSpec) -> Self
    {
        self.stderr = stderr;
        self
    }
}

/// What [`Backend::detach`](super::Backend::detach) leaves the released target doing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum DetachMode
{
    /// The target keeps running, even one that was job-control stopped before attach.
    #[default]
    Resume,
    /// The target stays stopped after the debugger lets go, in a state that another
    /// debugger can attach to or a job-control continue (`SIGCONT`) resumes. The
    /// backend documents how it stops the process.
    LeaveSuspended,
}

/// What one thread does when the target is resumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadAction
{
    /// Run freely.
    Continue,
    /// Execute exactly one instruction, then stop with [`StopEvent::SingleStep`].
    ///
    /// If a signal is passed to the thread in the same resume, the one instruction is the
    /// first instruction of the program's signal handler.
    Step,
    /// Stay suspended.
    Suspend,
}

/// Description of a resume, modelled on the GDB remote protocol's `vCont` packet.
///
/// Each thread runs [`action_for`](Self::action_for) its id: the last matching entry of
/// `thread_actions`, or `default_action` if none matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeRequest
{
    /// Action of every thread not named in `thread_actions`.
    pub default_action: ThreadAction,
    /// Per-thread overrides; when a thread appears more than once, the last entry wins.
    pub thread_actions: Vec<(ThreadId, ThreadAction)>,
    /// Signals to pass on, each to one thread; when a thread appears more than once,
    /// the last entry wins.
    ///
    /// A signal reported by [`StopEvent::Signal`] is held by the backend. It reaches the
    /// program only if the resume that next lets its thread run (`Continue` or `Step`)
    /// names it here. If that resume does not name it, the signal is discarded. While
    /// the thread stays `Suspend`ed the signal stays held, so the engine can step
    /// another thread first and pass the signal on later.
    ///
    /// Naming a thread whose action is `Suspend` is an error
    /// ([`BackendError::Unsupported`](super::BackendError::Unsupported)). A backend may
    /// also return `Unsupported` for a signal it is not holding for that thread, if the
    /// OS cannot inject new signals.
    pub signals: Vec<(ThreadId, i32)>,
    /// Signals to send afresh, each to one thread, whether or not the backend holds one
    /// for it. Every entry is sent, several to the same thread included, and none is
    /// reported as a stop. The engine uses it for signals it took without reporting a stop
    /// (its `set_signal_pass`): such a signal may have been discarded meanwhile by a resume
    /// that only stepped its thread.
    ///
    /// Naming a thread whose action is `Suspend` is an error, as for [`signals`](Self::signals).
    pub raised: Vec<(ThreadId, i32)>,
}

impl ResumeRequest
{
    /// Every thread performs `action`; no signal is delivered.
    #[must_use]
    pub fn all(action: ThreadAction) -> Self
    {
        Self {
            default_action: action,
            thread_actions: Vec::new(),
            signals: Vec::new(),
            raised: Vec::new(),
        }
    }

    /// Every thread continues; no signal is delivered.
    #[must_use]
    pub fn continue_all() -> Self
    {
        Self::all(ThreadAction::Continue)
    }

    /// `thread` single-steps while every other thread stays suspended.
    #[must_use]
    pub fn step(thread: ThreadId) -> Self
    {
        Self::all(ThreadAction::Suspend).with_thread(thread, ThreadAction::Step)
    }

    /// Add a per-thread override (later overrides win).
    #[must_use]
    pub fn with_thread(mut self, thread: ThreadId, action: ThreadAction) -> Self
    {
        self.thread_actions.push((thread, action));
        self
    }

    /// Pass `signal` on to `thread` when it resumes; see [`signals`](Self::signals).
    #[must_use]
    pub fn with_signal(mut self, thread: ThreadId, signal: i32) -> Self
    {
        self.signals.push((thread, signal));
        self
    }

    /// Send `signal` afresh to `thread` when it resumes; see [`raised`](Self::raised).
    #[must_use]
    pub fn with_raised(mut self, thread: ThreadId, signal: i32) -> Self
    {
        self.raised.push((thread, signal));
        self
    }

    /// The signal `thread` receives under this request, if any (last entry wins).
    #[must_use]
    pub fn signal_for(&self, thread: ThreadId) -> Option<i32>
    {
        self.signals
            .iter()
            .rev()
            .find(|(id, _)| *id == thread)
            .map(|(_, signal)| *signal)
    }

    /// Action `thread` performs: the last matching override, else the default.
    #[must_use]
    pub fn action_for(&self, thread: ThreadId) -> ThreadAction
    {
        self.thread_actions
            .iter()
            .rev()
            .find(|(id, _)| *id == thread)
            .map_or(self.default_action, |(_, action)| *action)
    }
}

/// An executable image (main program or library) mapped into the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedImage
{
    /// Path of the image file.
    pub path: PathBuf,
    /// Runtime address where the image is loaded.
    pub load_address: Address,
    /// The image's build identity, as far as the backend knows it at this stop.
    ///
    /// The session compares it with [`same_build`](crate::objfile::same_build): two known,
    /// different ids mean another build was loaded at the same path and address;
    /// [`BuildIdentity::Unknown`] is no evidence either way; [`BuildIdentity::Absent`]
    /// is no evidence across stops, so such an image is read again once per stop.
    pub build_id: BuildIdentity,
    /// Whether the adapter knows this image is the main executable. File and function
    /// breakpoints resolve in the image marked [`ImageRole::MainExecutable`], wherever
    /// it appears in the list, and in the libraries with debug info after it; a list
    /// without one resolves none.
    pub role: ImageRole,
}

/// What an image is to the process, as the adapter enumerating it knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageRole
{
    /// The program the process runs. An adapter marks at most one image this way.
    MainExecutable,
    /// A library, the program loader, or an image the adapter cannot tell is the program.
    Library,
}

/// Where the dynamic loader reports newly loaded images to a debugger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ImageLoadNotifier
{
    /// A one-shot bootstrap site (such as the executable's entry point) reached once the
    /// dynamic loader has mapped startup images and initialized its persistent notifier.
    Bootstrap(Address),
    /// The dynamic loader's persistent image-notification entry point, called whenever
    /// images are added or removed.
    Notifier(Address),
}

impl ImageLoadNotifier
{
    /// The runtime address to trap.
    #[must_use]
    pub const fn address(self) -> Address
    {
        match self {
            Self::Bootstrap(address) | Self::Notifier(address) => address,
        }
    }
}
