//! # Error Types
//!
//! Error handling for the debugger.
//!
//! We use `thiserror` to automatically generate `Error` trait implementations
//! and nice error messages. This makes error handling ergonomic while still
//! giving us full control over error types.

use thiserror::Error;

use self::backend::BackendError;
use self::source_lookup::SourceLookupError;

/// Main error type for debugger operations
///
/// This enum represents all the ways a debugger operation can fail.
/// Each variant corresponds to a specific error condition that can occur
/// when interacting with processes.
///
/// ## Why use an enum instead of String?
///
/// - **Type safety**: The compiler ensures we handle all error cases
/// - **Pattern matching**: Can match on specific error types
/// - **Better error messages**: Each variant can have a custom message
/// - **Error chaining**: Platform crates convert their own errors into these variants
///
/// ## Error Categories
///
/// 1. **Process errors**: ProcessNotFound, NotAttached, AlreadyAttached
/// 2. **State errors**: NotStopped, NotRunning
/// 3. **Breakpoint errors**: NoBreakpoint, BreakpointIdNotFound
/// 4. **Permission errors**: PermissionDenied
/// 5. **Resource errors**: ResourceExhausted (hardware breakpoint/watchpoint limits)
/// 6. **OS errors**: Os (any other operating-system failure, with the raw OS code)
/// 7. **I/O errors**: Io (for file operations, etc.)
#[derive(Error, Debug)]
pub enum DebuggerError
{
    /// The process with the given PID doesn't exist or has exited
    ///
    /// This happens when:
    /// - You provide an invalid PID
    /// - The process exited between when you got its PID and when you tried to attach
    /// - The PID was from a different system (if doing remote debugging)
    #[error("Process not found: PID {0}")]
    ProcessNotFound(u32),

    /// Insufficient permissions to debug the target process
    ///
    /// On macOS, this typically means:
    /// - `task_for_pid()` returned `KERN_PROTECTION_FAILURE`
    /// - Grant the debugger entitlement (`just sign-debugger`). Do not use `sudo` for tests
    ///
    /// There is no Linux or Windows backend. See the
    /// [macOS debugging entitlement](https://developer.apple.com/documentation/bundleresources/entitlements/com_apple_security_cs_debugger).
    #[error("Permission denied: {0}")]
    PermissionDenied(String),

    /// Invalid argument passed to a debugger function
    ///
    /// Examples:
    /// - Trying to read registers before attaching
    /// - Invalid memory address
    /// - Unsupported architecture
    #[error("Invalid argument: {0}")]
    InvalidArgument(String),

    /// No usable debug information was found in the image or a companion file. `detail`
    /// comes from the object format and says what was looked for and how to provide it.
    #[error("No debug information for {path}: {detail}")]
    NoDebugInfo
    {
        /// Executable whose symbols were requested.
        path: std::path::PathBuf,
        /// Discovery or generation failure.
        detail: String,
    },

    /// A loaded image's segment layout could not be read from the target, so its file
    /// addresses cannot be translated. `detail` is the original failure.
    #[error("Cannot map image {path}: {detail}")]
    ImageMapping
    {
        /// Loader-reported path of the image.
        path: std::path::PathBuf,
        /// Why its mapped header could not be read or parsed.
        detail: String,
    },

    /// Symbols for a loaded image could not be loaded for a reason other than missing
    /// debug information, for example because its file could not be read while Cargo
    /// replaced it. `source` is the original failure. The session keeps the failure
    /// only while the files the load read are unchanged: later requests return it again
    /// without reading them, and the first request after the image, its companion debug files or the
    /// debug cache changes on disk tries the load again.
    #[error("Cannot load symbols for {path}: {source}")]
    SymbolLoad
    {
        /// Loader-reported path of the image.
        path: std::path::PathBuf,
        /// The original failure.
        source: Box<DebuggerError>,
    },

    /// Operation requires the debugger to be attached to a process
    ///
    /// This error occurs when trying to perform an operation (like reading
    /// registers or memory) without first attaching to a process.
    ///
    /// ## Solution
    ///
    /// Launch or attach to a process before performing operations on it.
    #[error("Not attached to a process")]
    NotAttached,

    /// Operation requires the process to be stopped
    ///
    /// This error occurs when trying to perform an operation that requires
    /// the process to be stopped (like reading registers safely) while the
    /// process is still running.
    ///
    /// ## Solution
    ///
    /// Wait for the process to stop (for example with
    /// [`Session::wait`](crate::session::Session::wait)) before performing operations
    /// that require it to be stopped.
    #[error("Process must be stopped for this operation")]
    NotStopped,

    /// No breakpoint found at the specified address
    ///
    /// This error occurs when trying to remove, disable, or query a breakpoint
    /// that doesn't exist at the given address.
    #[error("No breakpoint at address 0x{0:016x}")]
    NoBreakpoint(u64),

    /// No breakpoint exists for the given identifier.
    #[error("No breakpoint with id {0}")]
    BreakpointIdNotFound(u64),

    /// A required resource has been exhausted
    ///
    /// This error occurs when attempting to use a resource that has reached its
    /// hardware or system-imposed limit. Common scenarios:
    ///
    /// - **Hardware breakpoints**: CPU debug registers are full
    ///   - x86-64: Maximum 4 hardware breakpoints (DR0-DR3)
    ///   - ARM64: Maximum 16 hardware breakpoints (DBGBVR0-15)
    /// - **Watchpoints**: Hardware watchpoint registers are full
    /// - **Threads**: Maximum number of threads reached (platform-dependent)
    ///
    /// ## Solution
    ///
    /// Remove some existing breakpoints/watchpoints before adding new ones, or
    /// use software breakpoints which don't have hardware limits.
    ///
    /// ## Example
    ///
    /// ```rust,no_run
    /// use ferros_core::Session;
    /// use ferros_core::breakpoints::BreakpointRequest;
    /// use ferros_core::error::DebuggerError;
    /// use ferros_core::types::Address;
    /// # fn example(session: &mut Session) -> ferros_core::Result<()> {
    ///
    /// # let address = Address::from(0x1000);
    /// let breakpoint_id = match session.add_breakpoint(BreakpointRequest::Hardware { address }) {
    ///     Err(DebuggerError::ResourceExhausted(msg)) => {
    ///         println!("Hardware breakpoint limit reached: {}", msg);
    ///         // Try software breakpoint instead
    ///         session.add_breakpoint(BreakpointRequest::Software { address })?
    ///     }
    ///     Ok(id) => id,
    ///     Err(e) => return Err(e),
    /// };
    /// # Ok(())
    /// # }
    /// ```
    #[error("Resource exhausted: {0}")]
    ResourceExhausted(String),

    /// Any other operating-system failure, carrying the raw OS code and message.
    #[error("OS error {code}: {message}")]
    Os
    {
        /// Raw error code reported by the operating system (errno, kern_return_t, ...).
        code: i64,
        /// Human-readable description of the failure.
        message: String,
    },

    /// I/O error (for file operations, etc.)
    ///
    /// Used for errors when reading/writing files, sockets, etc.
    /// This is a standard Rust `std::io::Error` converted to our error type.
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    /// A process is already being debugged, so `launch` or `attach` is refused.
    ///
    /// Returned by [`Session::launch`](crate::session::Session::launch) and
    /// [`Session::attach`](crate::session::Session::attach) while the session is
    /// stopped or running. Detach first, or wait for the process to exit.
    #[error("A process is already being debugged")]
    AlreadyAttached,

    /// Operation requires the process to be running.
    ///
    /// Returned by [`Session::wait`](crate::session::Session::wait) with no timeout
    /// while the process is stopped and no stop event is pending, since that wait
    /// would never return.
    #[error("Process must be running for this operation")]
    NotRunning,

    /// The named thread does not belong to the debugged process.
    #[error("No thread with id {0}")]
    ThreadNotFound(u64),

    /// The operation needs a selected thread, but the process has no thread to select.
    #[error("No thread is selected")]
    NoThreadSelected,

    /// An error reported by a [`Backend`](crate::backend::Backend), kept as is.
    ///
    /// [`BackendError::PermissionDenied`] is not wrapped: it converts to
    /// [`DebuggerError::PermissionDenied`] instead, so callers that match on that
    /// variant keep working.
    #[error(transparent)]
    Backend(BackendError),

    /// A source location or function name could not be translated to addresses: an
    /// unknown or ambiguous file or function, a line with no code, or unreadable debug
    /// info. The [`SourceLookupError`] is kept as is, so callers can match on it.
    #[error(transparent)]
    SourceLookup(#[from] SourceLookupError),
}

impl DebuggerError
{
    /// A copy of this error, so a kept failure can be reported again. An [`Io`](Self::Io)
    /// error keeps its kind and OS code (or, without one, its message) but not a custom
    /// payload's type.
    pub(crate) fn duplicate(&self) -> Self
    {
        match self {
            Self::ProcessNotFound(pid) => Self::ProcessNotFound(*pid),
            Self::PermissionDenied(message) => Self::PermissionDenied(message.clone()),
            Self::InvalidArgument(message) => Self::InvalidArgument(message.clone()),
            Self::NoDebugInfo { path, detail } => Self::NoDebugInfo {
                path: path.clone(),
                detail: detail.clone(),
            },
            Self::ImageMapping { path, detail } => Self::ImageMapping {
                path: path.clone(),
                detail: detail.clone(),
            },
            Self::SymbolLoad { path, source } => Self::SymbolLoad {
                path: path.clone(),
                source: Box::new(source.duplicate()),
            },
            Self::NotAttached => Self::NotAttached,
            Self::NotStopped => Self::NotStopped,
            Self::NoBreakpoint(address) => Self::NoBreakpoint(*address),
            Self::BreakpointIdNotFound(id) => Self::BreakpointIdNotFound(*id),
            Self::ResourceExhausted(message) => Self::ResourceExhausted(message.clone()),
            Self::Os { code, message } => Self::Os {
                code: *code,
                message: message.clone(),
            },
            Self::Io(error) => Self::Io(match error.raw_os_error() {
                Some(code) => std::io::Error::from_raw_os_error(code),
                None => std::io::Error::new(error.kind(), error.to_string()),
            }),
            Self::AlreadyAttached => Self::AlreadyAttached,
            Self::NotRunning => Self::NotRunning,
            Self::ThreadNotFound(id) => Self::ThreadNotFound(*id),
            Self::NoThreadSelected => Self::NoThreadSelected,
            Self::Backend(error) => Self::Backend(error.clone()),
            Self::SourceLookup(error) => Self::SourceLookup(error.clone()),
        }
    }
}

impl From<BackendError> for DebuggerError
{
    fn from(error: BackendError) -> Self
    {
        match error {
            BackendError::PermissionDenied(message) => Self::PermissionDenied(message),
            other => Self::Backend(other),
        }
    }
}

/// Convenience type alias for `Result<T, DebuggerError>`
///
/// This makes error handling more ergonomic. Instead of writing:
/// ```rust
/// use ferros_core::error::DebuggerError;
/// fn foo() -> std::result::Result<(), DebuggerError>
/// {
///     Ok(())
/// }
/// ```
/// We can write:
/// ```rust
/// use ferros_core::error::Result;
/// fn foo() -> Result<()>
/// {
///     Ok(())
/// }
/// ```
pub type Result<T> = std::result::Result<T, DebuggerError>;

/// [`BackendError`] lives here, below `arch` and `backend`, so `arch` (whose operations
/// return it) and `backend` name `error` and not each other (#549). `error` does not
/// re-export it publicly: its public path stays `ferros_core::backend::BackendError`
/// (and `ferros_core::BackendError`), through the re-export in `backend`.
pub(crate) mod backend
{
    /// Error returned by a [`Backend`](crate::backend::Backend) or an [`Arch`](crate::arch::Arch).
    ///
    /// The variants are deliberately few and portable: every operating system's failure
    /// is mapped onto one of them by the backend, so engine code never sees an OS type.
    #[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
    pub enum BackendError
    {
        /// The process, thread, or program does not exist, or the process has exited.
        #[error("not found: {0}")]
        NotFound(String),

        /// The operating system refused the operation for lack of privileges.
        #[error("permission denied: {0}")]
        PermissionDenied(String),

        /// The call is illegal in the backend's current state (for example reading
        /// registers while the target is running, or any target call with no process).
        #[error("invalid state: {0}")]
        InvalidState(String),

        /// `resume` was refused because a stop event is pending: one may arrive after the
        /// caller's last zero-timeout [`wait`](crate::backend::Backend::wait) and before `resume`
        /// checks the queue. Nothing was resumed and the target is still *Stopped*; the
        /// next `wait` returns that event.
        #[error("resume is not allowed while stop events are pending; drain them with wait")]
        StopPending,

        /// The backend or architecture does not support the requested operation.
        #[error("unsupported: {0}")]
        Unsupported(String),

        /// Detach completed local teardown despite a failure. The backend is *NoProcess*;
        /// the target may not have been fully released. Retrying detach is invalid.
        #[error("detach teardown completed with errors: {0}")]
        DetachCleanup(String),

        /// Kill completed local teardown despite a failure to confirm death or reaping.
        /// The backend is *NoProcess*; no exit status is claimed. Retrying kill is invalid.
        #[error("kill teardown completed with errors: {0}")]
        KillCleanup(String),

        /// Any other operating-system failure, carrying the raw OS code and message.
        #[error("OS error {code}: {message}")]
        Os
        {
            /// Raw error code reported by the operating system (errno, kern_return_t, ...).
            code: i64,
            /// Human-readable description of the failure.
            message: String,
        },
    }

    /// Result type of [`Backend`](crate::backend::Backend) and [`Arch`](crate::arch::Arch) operations.
    pub type BackendResult<T> = std::result::Result<T, BackendError>;
}

/// [`SourceLookupError`] lives here, below `symbols`, so `error` names no higher module
/// (#545). `error` does not re-export it publicly: its public path stays
/// `ferros_core::symbols::SourceLookupError`, through the re-export in `symbols`.
pub(crate) mod source_lookup
{
    /// Failure to translate a source location or a function name to addresses, or to read
    /// the debug info.
    #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
    pub enum SourceLookupError
    {
        /// The requested line is not a valid 1-based line number (line 0).
        #[error("invalid line {line}: source lines start at 1")]
        InvalidLine
        {
            /// The rejected line.
            line: u32,
        },

        /// No source file in the image's line tables matches the requested path.
        ///
        /// When `BinaryImage::skipped_debug_info` is not empty, the file may be in debug info
        /// that could not be read.
        #[error("no source file matching `{query}` has line information")]
        UnknownFile
        {
            /// The requested path, as given.
            query: String,
        },

        /// The requested path matches more than one distinct source file.
        #[error("`{query}` matches more than one source file: {}", candidates.join(", "))]
        AmbiguousFile
        {
            /// The requested path, as given.
            query: String,
            /// Every matching full path, sorted.
            candidates: Vec<String>,
        },

        /// The file has no code on the requested line or on any later line.
        #[error("{file} has no code at or after line {line} (last line with code: {last_line})")]
        NoCodeAtOrAfterLine
        {
            /// The full path of the matched file.
            file: String,
            /// The requested line.
            line: u32,
            /// The last line of the file that has code.
            last_line: u32,
        },

        /// A function name is empty or malformed (an empty `::` segment or unbalanced
        /// brackets), as rejected by `BinaryImage::function_addresses`.
        #[error("invalid function name `{query}`")]
        InvalidFunctionName
        {
            /// The rejected name, as given.
            query: String,
        },

        /// No function with code in the image matches the requested name.
        ///
        /// When `BinaryImage::skipped_debug_info` is not empty, the function may be in debug
        /// info that could not be read.
        #[error("no function matching `{query}`")]
        UnknownFunction
        {
            /// The requested name, as given.
            query: String,
        },

        /// The requested name matches functions with more than one distinct path, and none of
        /// those paths equals the whole name.
        #[error("`{query}` matches more than one function: {}", candidates.join(", "))]
        AmbiguousFunction
        {
            /// The requested name, as given.
            query: String,
            /// Every matching normalized path, sorted and distinct.
            candidates: Vec<String>,
        },

        /// The image's DWARF sections could not be loaded at all. Individual compilation units
        /// that cannot be parsed are skipped instead (see `BinaryImage::skipped_debug_info`).
        #[error("failed to read debug info: {0}")]
        DebugInfo(String),
    }
}
