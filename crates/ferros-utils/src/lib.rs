//! # Ferros Utilities
//!
//! Logging for the Ferros workspace, built on `tracing`, and the files a session keeps
//! on disk ([`session_files`]).
//!
//! The `logging` feature (on by default) initializes logging and re-exports the `tracing`
//! macros. `session_files` needs no feature and no dependency.

#[cfg(feature = "logging")]
pub mod logging;
pub mod session_files;

// Re-export commonly used logging functions for convenience
#[cfg(feature = "logging")]
pub use logging::{
    DEFAULT_MAX_LOG_BYTES, DEFAULT_MAX_LOG_FILE_BYTES, DEFAULT_MAX_LOG_FILES, LogFilter, LogFormat, LogLevel, LoggingError,
    LoggingSession, init_logging, init_logging_for_tui, init_logging_to_file, init_logging_with_level, is_dated_log_name,
    log_directory, start_file_logging,
};
pub use session_files::cache_directory;
#[cfg(feature = "logging")]
pub use tracing::{debug, error, info, trace, warn};
