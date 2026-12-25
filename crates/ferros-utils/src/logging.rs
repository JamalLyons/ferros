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
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Configuration and defaults ----`: `DEFAULT_MAX_LOG_FILES`, `DEFAULT_MAX_LOG_BYTES`, `DEFAULT_MAX_LOG_FILE_BYTES`, `LogFormat`, `LogLevel`, `LogFilter`.
//! - `---- Library initialization ----`: `init_logging`, `init_logging_with_level`.
//! - `---- Log files and pruning ----`: `log_directory`, `open_log_directory`, `dated_file_name`, `dated_file_name_with_sequence`, `civil_date`, `is_dated_log_name`, `LogFile`, `open_explicit_log`, `open_dated_log`, `hold_log`, `prune_logs`, `open_appender`.
//! - `---- Session file logging ----`: `LoggingSession`, `start_file_logging`, `LOG_FILE_ENV`, `chosen_log_file`, `open_session_log`, `TEST_WRITE_DELAY`, `test_write_delay`, `SlowWrites`, `init_logging_for_tui`, `init_logging_to_file`, `init_synchronous_file_logging`.
//! - `---- Subscriber installation and errors ----`: `init_logging_internal`, `initialization_failed`, `install`, `install_file_only`, `LoggingError`.

use std::fs::{self as files, File};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Mutex;
#[cfg(any(test, feature = "test-log-write-delay"))]
use std::time::Duration;
use std::time::UNIX_EPOCH;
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

use crate::session_files::{Claim, absolute_directory, claim_unused, hold};

// ---- Configuration and defaults ----

/// Default maximum number of dated session log files kept in [`log_directory`].
pub const DEFAULT_MAX_LOG_FILES: usize = 64;

/// Default maximum total size (in bytes) of dated session log files kept in [`log_directory`] (128 MiB).
pub const DEFAULT_MAX_LOG_BYTES: u64 = 128 * 1024 * 1024;

/// Default maximum size (in bytes) of a single running session's log file (16 MiB).
pub const DEFAULT_MAX_LOG_FILE_BYTES: u64 = 16 * 1024 * 1024;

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

// ---- Library initialization ----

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

// ---- Log files and pruning ----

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
#[cfg(test)]
fn dated_file_name(stem: &str) -> String
{
    dated_file_name_with_sequence(stem, 0)
}

/// `YYYY-MM-DD-<stem>-<pid>.log`, or with `-<sequence>` when an earlier session on the same
/// UTC day already used this process id.
fn dated_file_name_with_sequence(stem: &str, sequence: u32) -> String
{
    let since_epoch = std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let (year, month, day) = civil_date(since_epoch.as_secs() / 86_400);
    let pid = std::process::id();
    if sequence == 0 {
        format!("{year:04}-{month:02}-{day:02}-{stem}-{pid}.log")
    } else {
        format!("{year:04}-{month:02}-{day:02}-{stem}-{pid}-{sequence}.log")
    }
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

/// Whether `name` is a log file name [`log_directory`] gets: `YYYY-MM-DD-ferros...-<pid>.log`
/// (with an optional `-<n>` suffix when a pid is reused on the same day).
///
/// Tells the logs apart from other files when the directory is the OS temporary directory.
#[must_use]
pub fn is_dated_log_name(name: &str) -> bool
{
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let Some(rest) = name.strip_suffix(".log") else {
        return false;
    };
    let mut parts = rest.splitn(4, '-');
    let date = [4, 2, 2]
        .into_iter()
        .all(|length| parts.next().is_some_and(|part| part.len() == length && digits(part)));
    if !date {
        return false;
    }
    let Some(tail) = parts.next() else {
        return false;
    };
    let Some(after_stem) = tail.strip_prefix("ferros-tui-").or_else(|| tail.strip_prefix("ferros-")) else {
        return false;
    };
    match after_stem.split_once('-') {
        Some((pid, sequence)) => digits(pid) && digits(sequence),
        None => digits(after_stem),
    }
}

/// An open log file, bounded in size and marked as in use so `ferros clean` and pruning
/// keep it while the session runs.
///
/// For regular files, writes that would pass `max_bytes` compact the file in place, keeping
/// the newest half from a line boundary so the inode and its advisory lock never change.
/// Pipes and devices are written directly without seeking or truncating.
struct LogFile
{
    file: File,
    written: u64,
    max_bytes: u64,
    regular_file: bool,
}

impl LogFile
{
    fn from_regular(mut file: File, max_bytes: u64) -> io::Result<Self>
    {
        let written = file.seek(SeekFrom::End(0))?;
        Ok(Self {
            file,
            written,
            max_bytes,
            regular_file: true,
        })
    }

    fn from_non_regular(file: File) -> Self
    {
        Self {
            file,
            written: 0,
            max_bytes: 0,
            regular_file: false,
        }
    }

    /// Keep the newest half of the file (aligned to a newline) so `written + incoming <= max_bytes`.
    fn compact(&mut self, incoming: u64) -> io::Result<()>
    {
        let keep_budget = (self.max_bytes / 2).min(self.max_bytes.saturating_sub(incoming));
        if keep_budget == 0 {
            self.file.set_len(0)?;
            self.file.seek(SeekFrom::Start(0))?;
            self.written = 0;
            return Ok(());
        }
        let start = self.written.saturating_sub(keep_budget);
        self.file.seek(SeekFrom::Start(start))?;
        let mut tail = Vec::new();
        self.file.read_to_end(&mut tail)?;
        let kept = if start > 0 {
            tail.iter()
                .position(|&byte| byte == b'\n')
                .map_or(&[][..], |pos| &tail[pos + 1..])
        } else {
            &tail[..]
        };
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(kept)?;
        self.file.set_len(kept.len() as u64)?;
        self.written = kept.len() as u64;
        Ok(())
    }
}

impl io::Write for LogFile
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize>
    {
        let incoming = buf.len() as u64;
        if self.regular_file
            && self.max_bytes > 0
            && self.written > 0
            && self.written.saturating_add(incoming) > self.max_bytes
        {
            // A failed compaction must not stop the session from writing logs.
            if self.compact(incoming).is_err() {
                let _ = self.file.seek(SeekFrom::End(0));
            }
        }
        let n = self.file.write(buf)?;
        if self.regular_file {
            self.written = self.written.saturating_add(n as u64);
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()>
    {
        self.file.flush()
    }
}

/// Open an explicit log file, appending to it and holding a shared lock when it is a
/// regular file.
fn open_explicit_log(file: &Path, max_file_bytes: u64) -> Result<LogFile, LoggingError>
{
    // A second open and close of a pipe would end its reader.
    if files::metadata(file).is_ok_and(|found| !found.is_file()) {
        let opened = File::options().append(true).open(file).map_err(LoggingError::FileError)?;
        return Ok(LogFile::from_non_regular(opened));
    }
    let opened = hold_log(file).map_or_else(
        || {
            File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(file)
                .map_err(LoggingError::FileError)
        },
        Ok,
    )?;
    LogFile::from_regular(opened, max_file_bytes).map_err(LoggingError::FileError)
}

/// Create a fresh dated log file in `directory` and hold a shared lock on it.
///
/// If a file for today's date and this process id already exists (same-day pid reuse),
/// appends `-1`, `-2`, ... so the new session never appends to the old log.
fn open_dated_log(directory: &Path, stem: &str, max_file_bytes: u64) -> Result<(PathBuf, LogFile), LoggingError>
{
    let mut sequence: u32 = 0;
    let mut dir_retries: u32 = 0;
    loop {
        let path = directory.join(dated_file_name_with_sequence(stem, sequence));
        match hold(&path, || File::options().read(true).write(true).create_new(true).open(&path)) {
            Ok(Some(file)) => {
                return Ok((
                    path,
                    LogFile::from_regular(file, max_file_bytes).map_err(LoggingError::FileError)?,
                ));
            }
            // Removed before it was held (e.g. concurrent `ferros clean`).
            Ok(None) if dir_retries < 10 => {
                dir_retries += 1;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                sequence = sequence.checked_add(1).ok_or(LoggingError::FileError(error))?;
            }
            // Its directory was removed concurrently by `ferros clean`.
            Err(error) if error.kind() == io::ErrorKind::NotFound && dir_retries < 10 => {
                dir_retries += 1;
                files::create_dir_all(directory).map_err(LoggingError::FileError)?;
            }
            // Locking unsupported or contested: create the file without a lock.
            Err(error) if matches!(error.kind(), io::ErrorKind::Unsupported | io::ErrorKind::WouldBlock) => {
                match File::options().read(true).write(true).create_new(true).open(&path) {
                    Ok(file) => {
                        return Ok((
                            path,
                            LogFile::from_regular(file, max_file_bytes).map_err(LoggingError::FileError)?,
                        ));
                    }
                    Err(open_err) if open_err.kind() == io::ErrorKind::AlreadyExists => {
                        sequence = sequence.checked_add(1).ok_or(LoggingError::FileError(open_err))?;
                    }
                    Err(open_err) => return Err(LoggingError::FileError(open_err)),
                }
            }
            Err(error) => return Err(LoggingError::FileError(error)),
            Ok(None) => {
                return Err(LoggingError::FileError(io::Error::other(
                    "log file was repeatedly removed while opening",
                )));
            }
        }
    }
}

fn hold_log(file: &Path) -> Option<File>
{
    // A second open and close of a pipe would end its reader.
    if files::metadata(file).is_ok_and(|found| !found.is_file()) {
        return None;
    }
    // A few tries: each one lost means `ferros clean` ran at that very moment.
    for _ in 0..10 {
        match hold(file, || {
            File::options().read(true).write(true).create(true).truncate(false).open(file)
        }) {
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

/// Remove the oldest unused dated log files in `directory` until the count is at most
/// `max_files` and the total size is at most `max_bytes`.
///
/// Files held by a running session (including this one) are never removed, and any error
/// reading or removing files is ignored so pruning never fails a session.
fn prune_logs(directory: &Path, max_files: usize, max_bytes: u64)
{
    let Ok(read_dir) = files::read_dir(directory) else {
        return;
    };
    let mut entries = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        if !is_dated_log_name(name_str) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = files::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        entries.push((modified, name_str.to_owned(), path, meta.len()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut remaining_files = entries.len();
    let mut remaining_bytes: u64 = entries.iter().map(|entry| entry.3).sum();

    for (_, _, path, len) in entries {
        if remaining_files <= max_files && remaining_bytes <= max_bytes {
            break;
        }
        let Ok(Claim::Unused(_claim)) = claim_unused(&path) else {
            continue;
        };
        match files::remove_file(&path) {
            Ok(()) => {
                remaining_files = remaining_files.saturating_sub(1);
                remaining_bytes = remaining_bytes.saturating_sub(len);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                remaining_files = remaining_files.saturating_sub(1);
                remaining_bytes = remaining_bytes.saturating_sub(len);
            }
            Err(_) => {}
        }
    }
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

// ---- Session file logging ----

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
    let (file, directory, appender) = open_session_log(file)?;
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

/// Open the file a session logs to, returning `(file, directory, appender)`.
///
/// When using the default log directory, prunes old unused logs past
/// [`DEFAULT_MAX_LOG_FILES`] / [`DEFAULT_MAX_LOG_BYTES`] after holding the new log file.
fn open_session_log(explicit: Option<&Path>) -> Result<(PathBuf, PathBuf, LogFile), LoggingError>
{
    let Some(file) = chosen_log_file(explicit, env::var_os(LOG_FILE_ENV)) else {
        let directory = open_log_directory()?;
        let (path, appender) = open_dated_log(&directory, "ferros", DEFAULT_MAX_LOG_FILE_BYTES)?;
        prune_logs(&directory, DEFAULT_MAX_LOG_FILES, DEFAULT_MAX_LOG_BYTES);
        return Ok((path, directory, appender));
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
    let appender = open_explicit_log(&file, DEFAULT_MAX_LOG_FILE_BYTES)?;
    Ok((file, directory, appender))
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
    let directory = open_log_directory()?;
    let (file, appender) = open_dated_log(&directory, stem, DEFAULT_MAX_LOG_FILE_BYTES)?;
    prune_logs(&directory, DEFAULT_MAX_LOG_FILES, DEFAULT_MAX_LOG_BYTES);
    install_file_only(Mutex::new(appender), format, level.map(LogFilter::from).as_ref())?;
    Ok(file)
}

// ---- Subscriber installation and errors ----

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
