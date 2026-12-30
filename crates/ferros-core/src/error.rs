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
/// 1. **Process errors**: NotAttached, AlreadyAttached
/// 2. **State errors**: NotStopped, NotRunning
/// 3. **Breakpoint errors**: BreakpointIdNotFound
/// 4. **Permission errors**: PermissionDenied
/// 5. **Resource errors**: ResourceExhausted (hardware breakpoint/watchpoint limits)
/// 6. **Backend errors**: Backend (a missing process or thread, any other operating-system
///    failure with its raw OS code, and the rest of [`BackendError`])
/// 7. **I/O errors**: Io (for file operations, etc.)
///
/// The enum is `#[non_exhaustive]`: a new variant is not a breaking change, so a `match`
/// outside this crate needs a wildcard arm.
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum DebuggerError
{
    /// Insufficient permissions to debug the target process
    ///
    /// On macOS, this typically means:
    /// - `task_for_pid()` returned `KERN_PROTECTION_FAILURE`, or `KERN_FAILURE` for a
    ///   process that exists (macOS returns either for a refused task port)
    /// - Grant the debugger entitlement to the executable that hosts ferros: the `ferros`
    ///   CLI, or an embedder's own binary linking `ferros-sdk` (`just sign-debugger
    ///   <binary>`). Do not use `sudo` for tests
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
    /// use ferros_core::error::DebuggerError;
    /// # fn handle(result: ferros_core::Result<()>) -> ferros_core::Result<()> {
    ///
    /// match result {
    ///     Err(DebuggerError::ResourceExhausted(msg)) => {
    ///         println!("Resource limit reached: {}", msg);
    ///     }
    ///     other => return other,
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[error("Resource exhausted: {0}")]
    ResourceExhausted(String),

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

    /// A stop-scoped value handle is no longer valid because the target has stopped again,
    /// its memory or registers were modified, or the process ended.
    #[error("value handle is not from the current stop")]
    StaleHandle,

    /// The requested stack frame index is past the end of the thread's stack.
    #[error("no frame {index} (the stack has {count} frames)")]
    FrameNotFound
    {
        /// The requested 0-based frame index.
        index: usize,
        /// The number of frames on the stack.
        count: usize,
    },

    /// The controller worker thread has stopped and can no longer serve requests or
    /// deliver events.
    #[error("the controller thread has stopped")]
    ControllerStopped,

    /// A breakpoint edit was sent while a step runs, and the controller is set to refuse
    /// such edits rather than hold them until the step stops. Nothing was changed; wait
    /// for the step's stop, or interrupt it, and send the edit again.
    #[error("cannot edit breakpoints while a step runs")]
    EditDuringStep,

    /// An error reported by a [`Backend`](crate::backend::Backend), kept as is. A process
    /// that does not exist is [`BackendError::NotFound`]; any other operating-system
    /// failure is [`BackendError::Os`], with its raw code.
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
    #[must_use]
    pub fn duplicate(&self) -> Self
    {
        match self {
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
            Self::BreakpointIdNotFound(id) => Self::BreakpointIdNotFound(*id),
            Self::ResourceExhausted(message) => Self::ResourceExhausted(message.clone()),
            Self::Io(error) => Self::Io(match error.raw_os_error() {
                Some(code) => std::io::Error::from_raw_os_error(code),
                None => std::io::Error::new(error.kind(), error.to_string()),
            }),
            Self::AlreadyAttached => Self::AlreadyAttached,
            Self::NotRunning => Self::NotRunning,
            Self::ThreadNotFound(id) => Self::ThreadNotFound(*id),
            Self::NoThreadSelected => Self::NoThreadSelected,
            Self::StaleHandle => Self::StaleHandle,
            Self::FrameNotFound { index, count } => Self::FrameNotFound {
                index: *index,
                count: *count,
            },
            Self::ControllerStopped => Self::ControllerStopped,
            Self::EditDuringStep => Self::EditDuringStep,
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
    ///
    /// The enum is `#[non_exhaustive]`: a `match` outside this crate needs a wildcard arm.
    #[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
    #[non_exhaustive]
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
        ///
        /// Any other call on the target returns it too when the program that call was meant
        /// for is gone because the process replaced it: that stop, or the end of the
        /// process, is on its way to `wait`.
        #[error("a stop event is pending; take it with wait first")]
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
    /// How many candidates an ambiguous-file message lists before `... and N more`.
    const LISTED_CANDIDATES: usize = 5;

    /// The message of `SourceLookupError::AmbiguousFile` (issue #772): the first
    /// [`LISTED_CANDIDATES`] paths, one per line, then what to type instead: a longer suffix, or
    /// for a full path one of those listed.
    fn ambiguous_file_message(query: &str, candidates: &[String]) -> String
    {
        use std::fmt::Write as _;

        let mut message = format!("`{query}` matches more than one source file:");
        for path in candidates.iter().take(LISTED_CANDIDATES) {
            let _ = write!(message, "\n  {path}");
        }
        if let Some(more) = candidates.len().checked_sub(LISTED_CANDIDATES).filter(|&more| more > 0) {
            let _ = write!(message, "\n  ... and {more} more");
        }
        if query.starts_with('/') {
            message.push_str("\nuse one of these paths");
            return message;
        }
        let longer = candidates.first().and_then(|path| longer_suffix(query, path));
        match longer {
            Some(longer) => {
                let _ = write!(message, "\nuse a longer path, such as `{longer}`");
            }
            None => message.push_str("\nuse a longer path or the full path"),
        }
        message
    }

    /// `path`'s components from one before those `query` matches to the end: the next
    /// longer suffix that names `path`. `None` when `query` has no components or covers
    /// all of `path`.
    fn longer_suffix(query: &str, path: &str) -> Option<String>
    {
        let parts = |text: &str| -> Vec<String> {
            text.split(['/', '\\'])
                .filter(|part| !part.is_empty() && *part != ".")
                .map(str::to_owned)
                .collect()
        };
        let wanted = parts(query).len();
        let have = parts(path);
        let start = have.len().checked_sub(wanted + 1).filter(|_| wanted > 0)?;
        Some(have[start..].join("/"))
    }

    /// Failure to translate a source location or a function name to addresses, or to read
    /// the debug info.
    ///
    /// The enum is `#[non_exhaustive]`: a `match` outside this crate needs a wildcard arm.
    #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
    #[non_exhaustive]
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
        ///
        /// The message lists the first few candidates, one per line, and suggests a longer
        /// suffix taken from the first one.
        #[error("{}", ambiguous_file_message(query, candidates))]
        AmbiguousFile
        {
            /// The requested path, as given.
            query: String,
            /// Every matching full path, sorted. When the program's own files and
            /// dependency sources both match, only the program's own are kept.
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

        /// The requested line has no code, and no function whose code starts on or before
        /// it has code on a later line: the line lies between functions (a doc comment, an
        /// attribute, or an item with no code), so the lookup does not slide into the next
        /// function (issue #785).
        #[error("{file} has no code at line {line} or later in a function containing it")]
        NoCodeInEnclosingFunction
        {
            /// The full path of the matched file.
            file: String,
            /// The requested line.
            line: u32,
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

    #[cfg(test)]
    mod tests
    {
        use super::SourceLookupError;

        /// Issue #772: a long candidate list is cut to a few lines with a longer suffix.
        #[test]
        fn an_ambiguous_file_lists_a_few_candidates_one_per_line_and_a_longer_suffix()
        {
            let candidates: Vec<String> = (0..8).map(|n| format!("/deps/crate{n}/src/lib.rs")).collect();
            let error = SourceLookupError::AmbiguousFile {
                query: "src/lib.rs".into(),
                candidates,
            };
            assert_eq!(
                error.to_string(),
                "`src/lib.rs` matches more than one source file:\n  /deps/crate0/src/lib.rs\n  /deps/crate1/src/lib.rs\n  \
                 /deps/crate2/src/lib.rs\n  /deps/crate3/src/lib.rs\n  /deps/crate4/src/lib.rs\n  ... and 3 more\nuse a \
                 longer path, such as `crate0/src/lib.rs`"
            );

            let two = SourceLookupError::AmbiguousFile {
                query: "twin.rs".into(),
                candidates: vec!["/w/left/twin.rs".into(), "/w/right/twin.rs".into()],
            };
            assert_eq!(
                two.to_string(),
                "`twin.rs` matches more than one source file:\n  /w/left/twin.rs\n  /w/right/twin.rs\nuse a longer path, \
                 such as `left/twin.rs`"
            );

            let whole = SourceLookupError::AmbiguousFile {
                query: "a/b.rs".into(),
                candidates: vec!["a/b.rs".into(), "/x/a/b.rs".into()],
            };
            assert!(whole.to_string().ends_with("\nuse a longer path or the full path"), "{whole}");

            let full = SourceLookupError::AmbiguousFile {
                query: "/w/c/../b.rs".into(),
                candidates: vec!["c/../b.rs".into(), "long/w/b.rs".into()],
            };
            assert!(full.to_string().ends_with("  long/w/b.rs\nuse one of these paths"), "{full}");
        }
    }
}
