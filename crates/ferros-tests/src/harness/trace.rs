//! Backend traces of a test's launches, saved when the test fails or on request.
//!
//! Every [`TestContext`](super::TestContext) launch wraps its backend in a
//! [`RecordingBackend`] that writes to memory. When the test fails (panic, timeout or
//! stalled launch), or when [`RECORD_DIR_ENV`] names a directory, [`run`](super::run)
//! saves each launch's trace as `<test>-<n>.jsonl` and prints its path. A saved trace
//! replays in `ferros_core::backend::record::ReplayBackend` on any OS, so a race seen
//! once on macOS becomes a mock test (`tests/portable/backend_mock/replay.rs`).

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::{env, fs};

use ferros_core::backend::record::RecordingBackend;
use ferros_macos::MacOSBackend;

/// Environment variable naming the directory every harness test saves its backend
/// traces to, whether it passes or fails. Without it, only a failing test saves its
/// traces, to [`default_dir`].
pub const RECORD_DIR_ENV: &str = "FERROS_RECORD_DIR";

/// A trace sink shared between the recording backend and the harness.
#[derive(Clone, Default)]
pub(super) struct TraceBuffer(Arc<Mutex<Vec<u8>>>);

impl Write for TraceBuffer
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize>
    {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()>
    {
        Ok(())
    }
}

/// The traces of one test's launches, in launch order.
#[derive(Default)]
pub(super) struct Traces(Mutex<Vec<TraceBuffer>>);

impl Traces
{
    /// Wrap `backend` so its calls are recorded into a new buffer of this test.
    ///
    /// # Panics
    ///
    /// Never in practice: writing the header to memory cannot fail.
    pub(super) fn record(&self, backend: MacOSBackend) -> RecordingBackend<MacOSBackend>
    {
        let buffer = TraceBuffer::default();
        let recording = RecordingBackend::new(backend, buffer.clone()).expect("write a trace header to memory");
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(buffer);
        recording
    }

    /// Save every trace to [`dir`] when the test `failed` or [`RECORD_DIR_ENV`] is set;
    /// returns the saved paths. `test` names the files.
    pub(super) fn save(&self, test: &str, failed: bool) -> Vec<PathBuf>
    {
        if !failed && record_dir_env().is_none() {
            return Vec::new();
        }
        let dir = dir();
        let buffers = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        if buffers.is_empty() {
            return Vec::new();
        }
        if let Err(err) = fs::create_dir_all(&dir) {
            eprintln!("ferros-tests: could not create trace directory {}: {err}", dir.display());
            return Vec::new();
        }
        let mut saved = Vec::new();
        for (index, buffer) in buffers.iter().enumerate() {
            let path = dir.join(file_name(test, index));
            let bytes = buffer.0.lock().unwrap_or_else(PoisonError::into_inner);
            match fs::write(&path, &*bytes) {
                Ok(()) => saved.push(path),
                Err(err) => eprintln!("ferros-tests: could not save backend trace {}: {err}", path.display()),
            }
        }
        saved
    }
}

/// Where a test saves its traces: [`RECORD_DIR_ENV`] when set, otherwise [`default_dir`].
#[must_use]
pub fn dir() -> PathBuf
{
    record_dir_env().unwrap_or_else(default_dir)
}

fn record_dir_env() -> Option<PathBuf>
{
    env::var_os(RECORD_DIR_ENV).filter(|dir| !dir.is_empty()).map(PathBuf::from)
}

/// Where a failing test saves its traces without [`RECORD_DIR_ENV`]: `ferros-traces`
/// in the Cargo profile directory that holds the test executable (`target/debug`), or
/// the system temporary directory when the executable is not under Cargo's `deps`.
#[must_use]
pub fn default_dir() -> PathBuf
{
    env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
        .filter(|deps| deps.file_name().is_some_and(|name| name == "deps"))
        .and_then(Path::parent)
        .map_or_else(env::temp_dir, Path::to_path_buf)
        .join("ferros-traces")
}

/// The file a test named `test` (its thread name, `area::name`) saves its `index`th
/// launch's trace to, in [`dir`]: `area__name-<index>.jsonl`.
#[must_use]
pub fn file_name(test: &str, index: usize) -> String
{
    format!("{}-{index}.jsonl", file_stem(test))
}

/// A file-name stem for the test named `test` (`area::name` becomes `area__name`).
fn file_stem(test: &str) -> String
{
    let stem: String = test
        .replace("::", "__")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if stem.is_empty() { "ferros-test".to_owned() } else { stem }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn file_stem_keeps_the_test_path_readable()
    {
        assert_eq!(file_stem("stepping::step_over_returns"), "stepping__step_over_returns");
        assert_eq!(file_stem("a b/c"), "a_b_c");
        assert_eq!(file_stem(""), "ferros-test");
    }
}
