//! # Logging Utilities
//!
//! Logging infrastructure for Ferros using `tracing`.
//!
//! This module provides structured logging with support for:
//! - Multiple output formats (JSON for production, pretty for development)
//! - Environment variable configuration
//! - Log level filtering
//! - File and console output
//! - Structured fields and spans
//!
//! ## Quick Start
//!
//! ```rust,no_run
//! use ferros_utils::init_logging;
//!
//! // Initialize with default settings (reads from RUST_LOG env var)
//! init_logging().expect("Failed to initialize logging");
//!
//! // Use tracing macros throughout your code
//! tracing::info!("Application started");
//! tracing::debug!("Debug information");
//! tracing::error!("An error occurred");
//! ```
//!
//! ## Environment Variables
//!
//! - `RUST_LOG`: Set log level filter (e.g., `RUST_LOG=debug`, `RUST_LOG=ferros_core=debug`)
//! - `FERROS_LOG_FORMAT`: Set output format (`json` or `pretty`, default: `pretty`)
//! - `FERROS_LOG_FILE`: Optional path to the log file. [`init_logging`] also logs to
//!   the console; [`start_file_logging`] writes this file instead of the dated file
//!   in [`log_directory`] (an explicit `file` argument still wins).
//!
//! ## Examples
//!
//! ```rust,no_run
//! use ferros_utils::{LogFormat, LogLevel, init_logging_with_level};
//!
//! // Initialize with specific log level
//! init_logging_with_level(LogLevel::Debug, LogFormat::Pretty)
//!     .expect("Failed to initialize logging");
//!
//! // Initialize with JSON output for production
//! init_logging_with_level(LogLevel::Info, LogFormat::Json).expect("Failed to initialize logging");
//! ```

use std::fs::{self as files, File};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Mutex;
#[cfg(any(test, feature = "test-log-write-delay"))]
use std::time::Duration;
use std::{env, io};

use tracing::Level;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_log::AsLog as _;
use tracing_subscriber::fmt::time::SystemTime;
use tracing_subscriber::fmt::writer::MakeWriter;
use tracing_subscriber::fmt::{self};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{EnvFilter, Layer, Registry};

use crate::session_files::{absolute_directory, hold};

/// Log output format
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat
{
    /// Pretty-printed, human-readable format (default for development)
    Pretty,
    /// JSON format (default for production)
    Json,
}

impl FromStr for LogFormat
{
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err>
    {
        match s.to_lowercase().as_str() {
            "pretty" | "dev" | "development" => Ok(LogFormat::Pretty),
            "json" | "prod" | "production" => Ok(LogFormat::Json),
            _ => Err(format!("Unknown log format: {s}. Use 'pretty' or 'json'")),
        }
    }
}

/// Log level
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel
{
    /// Error level
    Error,
    /// Warning level
    Warn,
    /// Info level (default)
    Info,
    /// Debug level
    Debug,
    /// Trace level (most verbose)
    Trace,
}

impl From<LogLevel> for Level
{
    fn from(level: LogLevel) -> Self
    {
        match level {
            LogLevel::Error => Level::ERROR,
            LogLevel::Warn => Level::WARN,
            LogLevel::Info => Level::INFO,
            LogLevel::Debug => Level::DEBUG,
            LogLevel::Trace => Level::TRACE,
        }
    }
}

impl FromStr for LogLevel
{
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err>
    {
        match s.to_lowercase().as_str() {
            "error" | "err" => Ok(LogLevel::Error),
            "warn" | "warning" => Ok(LogLevel::Warn),
            "info" => Ok(LogLevel::Info),
            "debug" | "dbg" => Ok(LogLevel::Debug),
            "trace" => Ok(LogLevel::Trace),
            _ => Err(format!(
                "Unknown log level: {s}. Use 'error', 'warn', 'info', 'debug', or 'trace'"
            )),
        }
    }
}

impl LogLevel
{
    /// The `EnvFilter` spelling of this level.
    fn directive(self) -> &'static str
    {
        match self {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
            LogLevel::Trace => "trace",
        }
    }
}

/// A validated log filter: a [`LogLevel`] or `RUST_LOG`-style `EnvFilter` directives.
///
/// Parses a level (`debug`, and the aliases [`LogLevel`] accepts) or a
/// comma-separated directive list such as `info,ferros_core::session=trace`.
/// A single bare word that is not a level is rejected rather than read as a
/// target name, so a misspelt level (`debgu`) is an error; write `target=trace`
/// to enable one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFilter(String);

impl LogFilter
{
    /// The directives as `EnvFilter` reads them.
    #[must_use]
    pub fn as_str(&self) -> &str
    {
        &self.0
    }

    fn env_filter(&self) -> EnvFilter
    {
        // Validated when parsed, so the fallback is unreachable in practice.
        EnvFilter::try_new(&self.0).unwrap_or_else(|_| EnvFilter::new(Level::INFO.to_string()))
    }
}

impl From<LogLevel> for LogFilter
{
    fn from(level: LogLevel) -> Self
    {
        LogFilter(level.directive().to_owned())
    }
}

impl FromStr for LogFilter
{
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err>
    {
        let text = s.trim();
        if let Ok(level) = text.parse::<LogLevel>() {
            return Ok(level.into());
        }
        if text.is_empty() || (!text.contains(['=', ',', '[']) && text != "off") {
            return Err(format!(
                "Unknown log level or filter: {s}. Use 'error', 'warn', 'info', 'debug', 'trace', or directives such as \
                 'info,ferros_core::session=trace'"
            ));
        }
        EnvFilter::try_new(text).map_err(|error| format!("Invalid log filter {s}: {error}"))?;
        Ok(LogFilter(text.to_owned()))
    }
}

/// Initialize logging with default settings
///
/// Reads configuration from environment variables:
/// - `RUST_LOG`: Log level filter (e.g., `debug`, `ferros_core=debug`)
/// - `FERROS_LOG_FORMAT`: Output format (`json` or `pretty`, default: `pretty`)
/// - `FERROS_LOG_FILE`: Optional path to log file
///
/// ## Example
///
/// ```rust,no_run
/// use ferros_utils::init_logging;
///
/// init_logging().expect("Failed to initialize logging");
/// tracing::info!("Application started");
/// ```
///
/// ## Errors
///
/// Returns an error if:
/// - Logging is already initialized
/// - Invalid environment variable values
/// - File logging fails (if `FERROS_LOG_FILE` is set)
pub fn init_logging() -> Result<(), LoggingError>
{
    // Read format from environment or default to pretty
    let format = env::var("FERROS_LOG_FORMAT")
        .ok()
        .and_then(|s| LogFormat::from_str(&s).ok())
        .unwrap_or(LogFormat::Pretty);

    // Read log level from RUST_LOG or default to INFO
    let default_level = env::var("RUST_LOG")
        .unwrap_or_else(|_| "info".to_string())
        .parse::<LogLevel>()
        .map(Into::into)
        .unwrap_or(Level::INFO);

    init_logging_internal(format, default_level)
}

/// Initialize logging with explicit level and format
///
/// ## Example
///
/// ```rust,no_run
/// use ferros_utils::{LogFormat, LogLevel, init_logging_with_level};
///
/// init_logging_with_level(LogLevel::Debug, LogFormat::Pretty)
///     .expect("Failed to initialize logging");
/// ```
///
/// ## Errors
///
/// Returns an error if logging is already initialized or file logging fails.
pub fn init_logging_with_level(level: LogLevel, format: LogFormat) -> Result<(), LoggingError>
{
    init_logging_internal(format, level.into())
}

/// The directory that holds the Ferros log files, always an absolute path.
///
/// `~/.ferros` when `HOME` is set and not empty, otherwise the OS temporary
/// directory. A relative result (a relative `HOME` or `TMPDIR`) is joined onto
/// the working directory, and an empty `TMPDIR` means `/tmp` on Unix. Every file
/// logger opens this directory, and `ferros find-logs` prints it, so the two
/// cannot disagree. The path is built from the OS string, so a home directory
/// that is not valid Unicode works.
#[must_use]
pub fn log_directory() -> PathBuf
{
    let directory = match env::var_os("HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home).join(".ferros"),
        _ => env::temp_dir(),
    };
    absolute_directory(directory)
}

/// Create [`log_directory`] if needed and return it.
fn open_log_directory() -> Result<PathBuf, LoggingError>
{
    let directory = log_directory();
    std::fs::create_dir_all(&directory).map_err(LoggingError::FileError)?;
    Ok(directory)
}

/// `YYYY-MM-DD-<stem>-<pid>.log` for today (UTC) and this process.
///
/// The process id keeps two concurrent sessions out of each other's file.
fn dated_file_name(stem: &str) -> String
{
    let since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let (year, month, day) = civil_date(since_epoch.as_secs() / 86_400);
    format!("{year:04}-{month:02}-{day:02}-{stem}-{}.log", std::process::id())
}

/// The proleptic Gregorian `(year, month, day)` of `days` days after 1970-01-01.
///
/// Howard Hinnant's `civil_from_days`, restricted to dates on or after the epoch.
fn civil_date(days: u64) -> (u64, u64, u64)
{
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

/// Whether `name` is a log file name [`log_directory`] gets: `YYYY-MM-DD-ferros...-<pid>.log`.
///
/// Tells the logs apart from other files when the directory is the OS temporary directory.
#[must_use]
pub fn is_dated_log_name(name: &str) -> bool
{
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let Some((stem, pid)) = name.strip_suffix(".log").and_then(|name| name.rsplit_once('-')) else {
        return false;
    };
    let mut parts = stem.splitn(4, '-');
    let date = [4, 2, 2]
        .into_iter()
        .all(|length| parts.next().is_some_and(|part| part.len() == length && digits(part)));
    date && digits(pid) && matches!(parts.next(), Some("ferros" | "ferros-tui"))
}

/// An open log file, marked as in use so `ferros clean` keeps it while the session runs.
struct LogFile
{
    appender: RollingFileAppender,
    /// `None` for a device or a pipe, and where the lock cannot be had: logging goes on
    /// without the mark.
    _held: Option<File>,
}

impl io::Write for LogFile
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize>
    {
        self.appender.write(buf)
    }

    fn flush(&mut self) -> io::Result<()>
    {
        self.appender.flush()
    }
}

/// Open the log of a session: `file`, never rotated.
fn open_log(file: &Path) -> Result<LogFile, LoggingError>
{
    // Held before the appender opens it, so both have the same file.
    let held = hold_log(file);
    Ok(LogFile {
        appender: open_appender(file, Rotation::NEVER)?,
        _held: held,
    })
}

fn hold_log(file: &Path) -> Option<File>
{
    // A second open and close of a pipe would end its reader.
    if files::metadata(file).is_ok_and(|found| !found.is_file()) {
        return None;
    }
    // A few tries: each one lost means `ferros clean` ran at that very moment.
    for _ in 0..10 {
        match hold(file, || File::options().append(true).create(true).open(file)) {
            Ok(Some(held)) => return Some(held),
            // Removed before it was held.
            Ok(None) => {}
            // Its directory was removed.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                files::create_dir_all(file.parent()?).ok()?;
            }
            Err(_) => return None,
        }
    }
    None
}

/// Open `file` (appending, created if missing) with the given rotation.
fn open_appender(file: &Path, rotation: Rotation) -> Result<RollingFileAppender, LoggingError>
{
    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    RollingFileAppender::builder()
        .rotation(rotation)
        .filename_prefix(name)
        .build(file.parent().unwrap_or_else(|| Path::new(".")))
        .map_err(|error| LoggingError::FileError(io::Error::other(error)))
}

/// A running file logger that owns its flush worker.
///
/// Records are written by a background worker. Keep the session alive until the
/// program is about to exit; dropping it (or [`LoggingSession::finish`]) flushes
/// the records written so far. Without it, records written just before exit can
/// be lost.
///
/// The flush is bounded: dropping waits about 100 ms to queue the shutdown and
/// then up to about one second for the worker to drain. A worker still behind
/// after that (a sink that blocks, or a full queue) is abandoned and its
/// remaining records are lost, so exit never hangs on the log file.
#[derive(Debug)]
#[must_use = "dropping the session stops the log worker; hold it until the program exits"]
pub struct LoggingSession
{
    file: PathBuf,
    directory: PathBuf,
    worker: WorkerGuard,
}

impl LoggingSession
{
    /// The log file this session writes to.
    #[must_use]
    pub fn path(&self) -> &Path
    {
        &self.file
    }

    /// The directory holding [`LoggingSession::path`]: [`log_directory`] (what
    /// `ferros find-logs` prints) unless an explicit file was chosen.
    #[must_use]
    pub fn directory(&self) -> &Path
    {
        &self.directory
    }

    /// Flush the records written so far (within the bound above) and stop the worker.
    pub fn finish(self)
    {
        drop(self.worker);
    }
}

/// Start file-only logging for an interactive or batch debugging session.
///
/// Nothing is written to stdout or stderr, so the session output stays
/// deterministic. The log file is, in priority order: `file` (the CLI's
/// `--log-file`), then `FERROS_LOG_FILE` when set and not empty, then
/// `YYYY-MM-DD-ferros-<pid>.log` in [`log_directory`]. An explicit file is made
/// absolute, its parent directory is created, and records are appended; nothing
/// is written to [`log_directory`] then. `filter` overrides `RUST_LOG`, which
/// otherwise applies, defaulting to `INFO`.
///
/// The returned [`LoggingSession`] owns the background worker. Hold it until
/// the program returns from `main`; dropping it flushes the records written
/// just before exit.
///
/// ## Errors
///
/// [`LoggingError::FileError`] when the log directory or file cannot be opened.
/// [`LoggingError::InitializationFailed`] when a global subscriber is already installed.
pub fn start_file_logging(
    filter: Option<&LogFilter>,
    format: LogFormat,
    file: Option<&Path>,
) -> Result<LoggingSession, LoggingError>
{
    let (file, directory) = session_log_file(file)?;
    let appender = open_log(&file)?;
    #[cfg(any(test, feature = "test-log-write-delay"))]
    let appender = SlowWrites {
        inner: appender,
        delay: test_write_delay(),
    };
    let (writer, worker) = tracing_appender::non_blocking(appender);
    install_file_only(writer, format, filter)?;
    Ok(LoggingSession { file, directory, worker })
}

/// Environment variable naming an explicit log file.
const LOG_FILE_ENV: &str = "FERROS_LOG_FILE";

/// The explicit log file, if any: `explicit` wins, then a non-empty `env_value`.
fn chosen_log_file(explicit: Option<&Path>, env_value: Option<std::ffi::OsString>) -> Option<PathBuf>
{
    explicit
        .map(Path::to_path_buf)
        .or_else(|| env_value.filter(|value| !value.is_empty()).map(PathBuf::from))
}

/// The file a session logs to and the directory holding it, created if needed.
fn session_log_file(explicit: Option<&Path>) -> Result<(PathBuf, PathBuf), LoggingError>
{
    let Some(file) = chosen_log_file(explicit, env::var_os(LOG_FILE_ENV)) else {
        let directory = open_log_directory()?;
        return Ok((directory.join(dated_file_name("ferros")), directory));
    };
    let file = std::path::absolute(&file).map_err(LoggingError::FileError)?;
    let (Some(directory), Some(_)) = (file.parent(), file.file_name()) else {
        return Err(LoggingError::FileError(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("log file {} has no file name", file.display()),
        )));
    };
    let directory = directory.to_path_buf();
    std::fs::create_dir_all(&directory).map_err(LoggingError::FileError)?;
    Ok((file, directory))
}

/// Test-only: milliseconds the background worker waits before each write.
///
/// The exit tests set it so the last record is provably still queued when the
/// program returns from `main`; only a flush that waits for the worker gets that
/// record into the file.
#[cfg(any(test, feature = "test-log-write-delay"))]
const TEST_WRITE_DELAY: &str = "FERROS_TEST_LOG_WRITE_DELAY_MS";

#[cfg(any(test, feature = "test-log-write-delay"))]
fn test_write_delay() -> Option<Duration>
{
    let millis = env::var(TEST_WRITE_DELAY).ok()?.parse().ok()?;
    Some(Duration::from_millis(millis))
}

/// The log file behind the background worker, optionally slowed for tests.
#[cfg(any(test, feature = "test-log-write-delay"))]
struct SlowWrites<W>
{
    inner: W,
    delay: Option<Duration>,
}

#[cfg(any(test, feature = "test-log-write-delay"))]
impl<W: io::Write> io::Write for SlowWrites<W>
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize>
    {
        if let Some(delay) = self.delay {
            std::thread::sleep(delay);
        }
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()>
    {
        self.inner.flush()
    }
}

/// Initialize logging for TUI mode (file-only, no stdout)
///
/// This function configures logging to write only to a file, not to stdout/stderr,
/// which prevents log messages from interfering with the TUI display.
///
/// The log file is `YYYY-MM-DD-ferros-tui-<pid>.log` in [`log_directory`]. The file is
/// written synchronously, so no record is lost at exit and the caller holds nothing.
///
/// ## Arguments
///
/// * `level` - Optional log level. If `None`, uses `RUST_LOG` environment variable or defaults to `INFO`.
///
/// ## Example
///
/// ```rust,no_run
/// use ferros_utils::{LogLevel, init_logging_for_tui};
///
/// // Use default (INFO or RUST_LOG)
/// init_logging_for_tui(None).expect("Failed to initialize logging for TUI");
///
/// // Or specify a level explicitly
/// init_logging_for_tui(Some(LogLevel::Debug)).expect("Failed to initialize logging for TUI");
/// ```
///
/// ## Errors
///
/// Returns an error if logging is already initialized or file creation fails.
pub fn init_logging_for_tui(level: Option<LogLevel>) -> Result<PathBuf, LoggingError>
{
    init_synchronous_file_logging("ferros-tui", level, LogFormat::Pretty)
}

/// Initialize file-only logging for a caller that cannot hold a [`LoggingSession`].
///
/// `YYYY-MM-DD-ferros-<pid>.log` in [`log_directory`], written synchronously: each record
/// reaches the file before the logging call returns, so nothing needs flushing at
/// exit. Prefer [`start_file_logging`] where the caller can own a value.
///
/// ## Errors
///
/// Returns an error if logging is already initialized or the log file cannot be opened.
pub fn init_logging_to_file(level: Option<LogLevel>, format: LogFormat) -> Result<PathBuf, LoggingError>
{
    init_synchronous_file_logging("ferros", level, format)
}

fn init_synchronous_file_logging(stem: &str, level: Option<LogLevel>, format: LogFormat) -> Result<PathBuf, LoggingError>
{
    let file = open_log_directory()?.join(dated_file_name(stem));
    let appender = open_log(&file)?;
    install_file_only(Mutex::new(appender), format, level.map(LogFilter::from).as_ref())?;
    Ok(file)
}

fn init_logging_internal(format: LogFormat, default_level: Level) -> Result<(), LoggingError>
{
    // Build environment filter
    // RUST_LOG can override the default level with more specific filters
    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level.to_string()));

    // Check if file logging is requested. The file is written synchronously: this
    // entry point returns no value to hold, so a background worker could not be flushed.
    let log_file = env::var("FERROS_LOG_FILE")
        .ok()
        .map(PathBuf::from)
        .map(|path| open_appender(&path, Rotation::DAILY).map(Mutex::new))
        .transpose()?;

    match format {
        LogFormat::Pretty => {
            let console_layer = fmt::layer()
                .with_target(true)
                .with_thread_ids(true)
                .with_thread_names(true)
                .with_file(true)
                .with_line_number(true)
                .with_timer(SystemTime)
                .with_ansi(true)
                .with_writer(io::stdout)
                .with_filter(env_filter.clone());

            if let Some(appender) = log_file {
                // File logging with pretty format
                let file_layer = fmt::layer()
                    .with_writer(appender)
                    .with_target(true)
                    .with_thread_ids(true)
                    .with_thread_names(true)
                    .with_file(true)
                    .with_line_number(true)
                    .with_timer(SystemTime)
                    .with_ansi(false) // No ANSI in files
                    .with_filter(env_filter);

                install(Registry::default().with(console_layer).with(file_layer))?;
            } else {
                // Console only
                install(Registry::default().with(console_layer))?;
            }
        }
        LogFormat::Json => {
            let console_layer = fmt::layer()
                .json()
                .with_target(true)
                .with_thread_ids(true)
                .with_thread_names(true)
                .with_file(true)
                .with_line_number(true)
                .with_timer(SystemTime)
                .with_current_span(true)
                .with_span_list(true)
                .with_writer(io::stdout)
                .with_filter(env_filter.clone());

            if let Some(appender) = log_file {
                // File logging with JSON format
                let file_layer = fmt::layer()
                    .json()
                    .with_writer(appender)
                    .with_target(true)
                    .with_thread_ids(true)
                    .with_thread_names(true)
                    .with_file(true)
                    .with_line_number(true)
                    .with_timer(SystemTime)
                    .with_current_span(true)
                    .with_span_list(true)
                    .with_filter(env_filter);

                install(Registry::default().with(console_layer).with(file_layer))?;
            } else {
                // Console only
                install(Registry::default().with(console_layer))?;
            }
        }
    }

    Ok(())
}

fn initialization_failed(error: impl std::fmt::Display) -> LoggingError
{
    LoggingError::InitializationFailed(error.to_string())
}

/// Install `subscriber` as the global default, then forward `log` records to it.
///
/// The `log` bridge is optional: when another `log` logger is already installed,
/// that logger keeps the `log` records and the tracing subscriber still works.
/// Installing both in one step would leave the subscriber installed but report
/// failure, so the caller would drop its worker and lose every later record.
fn install<S>(subscriber: S) -> Result<(), LoggingError>
where
    S: tracing::Subscriber + Send + Sync + 'static,
{
    tracing::subscriber::set_global_default(subscriber).map_err(initialization_failed)?;
    let _ = tracing_log::LogTracer::builder()
        .with_max_level(tracing::level_filters::LevelFilter::current().as_log())
        .init();
    Ok(())
}

/// Install a global file-only subscriber that writes to `writer`.
fn install_file_only<W>(writer: W, format: LogFormat, explicit: Option<&LogFilter>) -> Result<(), LoggingError>
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    // Build environment filter
    // Priority:
    // 1. If explicit is Some (from --log-level CLI flag), use it
    // 2. If RUST_LOG is set, use it (allows module-specific filters like "ferros_core=debug")
    // 3. Otherwise, use INFO as default
    let env_filter = if let Some(filter) = explicit {
        // Explicit level or directives from CLI take precedence
        filter.env_filter()
    } else if let Ok(rust_log) = env::var("RUST_LOG") {
        // Use RUST_LOG (supports both simple levels and module-specific filters)
        EnvFilter::try_new(&rust_log).unwrap_or_else(|_| EnvFilter::new(Level::INFO.to_string()))
    } else {
        // Default to INFO
        EnvFilter::new(Level::INFO.to_string())
    };

    match format {
        LogFormat::Pretty => {
            let file_layer = fmt::layer()
                .with_writer(writer)
                .with_target(true)
                .with_thread_ids(true)
                .with_thread_names(true)
                .with_file(true)
                .with_line_number(true)
                .with_timer(SystemTime)
                .with_ansi(false) // No ANSI in files
                .with_filter(env_filter);

            install(Registry::default().with(file_layer))
        }
        LogFormat::Json => {
            let file_layer = fmt::layer()
                .json()
                .with_writer(writer)
                .with_target(true)
                .with_thread_ids(true)
                .with_thread_names(true)
                .with_file(true)
                .with_line_number(true)
                .with_timer(SystemTime)
                .with_current_span(true)
                .with_span_list(true)
                .with_filter(env_filter);

            install(Registry::default().with(file_layer))
        }
    }
}

/// Logging initialization error
#[derive(Debug, thiserror::Error)]
pub enum LoggingError
{
    /// Invalid log format
    #[error("Invalid log format: {0}")]
    InvalidFormat(String),

    /// Invalid log level
    #[error("Invalid log level: {0}")]
    InvalidLevel(String),

    /// Failed to initialize logging
    #[error("Failed to initialize logging: {0}")]
    InitializationFailed(String),

    /// File logging error
    #[error("File logging error: {0}")]
    FileError(#[from] io::Error),
}

#[cfg(test)]
mod tests;
