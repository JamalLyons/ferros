//! Replaying [`Backend`] that answers every call from a recorded JSONL trace.
//!
//! [`ReplayBackend`] reads a trace written by [`RecordingBackend`](super::RecordingBackend)
//! and, for each call the engine makes, checks it against the next recorded call and
//! returns the recorded result. It touches no process and no operating-system API, so a
//! trace recorded on one machine drives the engine on any other.
//!
//! ## Matching
//!
//! Calls must arrive in the recorded order with the recorded arguments, with two
//! exceptions that would otherwise differ on every run:
//!
//! - `launch` matches any [`LaunchSpec`]: a spec names machine-local paths (the program,
//!   capture files) and per-run arguments.
//! - `wait` matches on whether a timeout was given, not on its length: the engine
//!   computes the remaining time of a deadline from the clock.
//!
//! A `thread_name` call when the next record is not one answers `None` and takes no
//! record, so a trace recorded before thread names were read still replays. A
//! `pending_stops` call likewise answers no events.
//!
//! ## Divergence
//!
//! The first call that does not match (a different method or argument, or a call past the
//! end of the trace) is a [`ReplayDivergence`]. It is logged, kept, and returned by every
//! fallible call from then on as [`BackendError::InvalidState`] whose message names the
//! call that diverged. The engine swallows some backend errors (a session's drop ignores
//! the result of `kill`), so a test checks the outcome with [`ReplayHandle::finish`],
//! which also fails when recorded calls were never made.
//!
//! The trace does not hold the target's image files. A session that parses images reads
//! them through its [`ObjectFormat`](crate::objfile::ObjectFormat), so such a trace only
//! replays with the format that recorded it, on a machine that has the same files.

use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::schema::{
    BackendCall, BackendOutcome, TRACE_FORMAT_VERSION, TraceDuration, TraceHeader, TraceLaunchSpec, TraceLine, TraceRecord,
    TraceRegisters, TraceResult, TraceResumeRequest, TraceWatchpoint, decode_hex, encode_hex, process_id_raw,
};
use crate::arch::Arch;
use crate::backend::{
    Backend, BackendError, BackendResult, DetachMode, HardwareWatchpoint, ImageLoadNotifier, LaunchSpec, LoadedImage,
    ResumeRequest, StopEvent,
};
use crate::types::{Address, Architecture, MemoryRegion, ProcessId, Registers, ThreadId};

/// Why a trace could not be loaded, or why a replay did not follow it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplayError
{
    /// The trace could not be read.
    #[error("reading the trace: {0}")]
    Io(String),
    /// A line is not a valid trace line.
    #[error("trace line {line}: {message}")]
    Parse
    {
        /// One-based line number.
        line: usize,
        /// What was wrong with it.
        message: String,
    },
    /// The first line is not a [`TraceLine::Header`], or a second header follows it.
    #[error("trace line {line}: expected {expected}")]
    Header
    {
        /// One-based line number.
        line: usize,
        /// What the line should have been.
        expected: &'static str,
    },
    /// The header names a format version this build does not read.
    #[error("trace format version {found} is not supported (this build reads version {TRACE_FORMAT_VERSION})")]
    Version
    {
        /// Version in the header.
        found: u32,
    },
    /// A call record's sequence number is not its position in the trace.
    #[error("trace line {line}: call has seq {found}, expected {expected}")]
    Sequence
    {
        /// One-based line number.
        line: usize,
        /// Sequence number that position should hold.
        expected: u64,
        /// Sequence number found.
        found: u64,
    },
    /// The engine made a call the trace does not have.
    #[error(transparent)]
    Diverged(Box<ReplayDivergence>),
    /// The engine stopped before making every recorded call.
    #[error("replay ended with {remaining} recorded call(s) never made; next is #{seq}: {next}")]
    Unconsumed
    {
        /// Sequence number of the first call not made.
        seq: u64,
        /// How many recorded calls were not made.
        remaining: usize,
        /// The first call not made.
        next: Box<CallSummary>,
    },
}

/// The first call of a replay that did not match the trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayDivergence
{
    /// Sequence number the call would have had.
    pub seq: u64,
    /// The call the engine made.
    pub actual: CallSummary,
    /// The call recorded at `seq`, or `None` past the end of the trace.
    pub expected: Option<CallSummary>,
    /// Why the recorded call could not answer it, when the method and arguments matched
    /// but the recorded result has the wrong shape (a malformed trace).
    pub detail: Option<String>,
}

impl fmt::Display for ReplayDivergence
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "replay diverged at call #{}: the engine called {}", self.seq, self.actual)?;
        match (&self.expected, &self.detail) {
            (_, Some(detail)) => write!(f, ", but the recorded result is unusable: {detail}"),
            (Some(expected), None) => write!(f, ", but the trace has {expected}"),
            (None, None) => write!(f, ", but the trace ended"),
        }
    }
}

impl std::error::Error for ReplayDivergence {}

/// A one-line, human-readable rendering of a [`BackendCall`] for divergence messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSummary(pub BackendCall);

impl fmt::Display for CallSummary
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match &self.0 {
            BackendCall::Launch { spec } => write!(f, "launch({})", spec.program),
            BackendCall::Attach { pid } => write!(f, "attach({pid})"),
            BackendCall::Detach { mode } => write!(f, "detach({mode:?})"),
            BackendCall::HoldAttachedOnDrop => f.write_str("hold_attached_on_drop()"),
            BackendCall::Kill => f.write_str("kill()"),
            BackendCall::Wait { timeout: None } => f.write_str("wait(None)"),
            BackendCall::Wait { timeout: Some(timeout) } => {
                write!(f, "wait(Some({:?}))", Duration::from(*timeout))
            }
            BackendCall::Resume { request } => write!(f, "resume({request:?})"),
            BackendCall::Interrupt => f.write_str("interrupt()"),
            BackendCall::Threads => f.write_str("threads()"),
            BackendCall::ThreadName { thread } => write!(f, "thread_name(thread {thread})"),
            BackendCall::PendingStops => f.write_str("pending_stops()"),
            BackendCall::ReadRegisters { thread } => write!(f, "read_registers(thread {thread})"),
            BackendCall::WriteRegisters { thread, .. } => write!(f, "write_registers(thread {thread}, ..)"),
            BackendCall::ReadMemory { address, len } => write!(f, "read_memory({address:#x}, {len})"),
            BackendCall::WriteMemory { address, data } => write!(f, "write_memory({address:#x}, {data})"),
            BackendCall::MemoryRegions => f.write_str("memory_regions()"),
            BackendCall::Images => f.write_str("images()"),
            BackendCall::ImageLoadNotifier => f.write_str("image_load_notifier()"),
            BackendCall::WatchpointSlots => f.write_str("watchpoint_slots()"),
            BackendCall::SetWatchpoints { watchpoints } => write!(f, "set_watchpoints({watchpoints:?})"),
            BackendCall::HardwareBreakpointSlots => f.write_str("hardware_breakpoint_slots()"),
            BackendCall::SetHardwareBreakpoints { addresses } => {
                write!(f, "set_hardware_breakpoints({addresses:#x?})")
            }
            BackendCall::Architecture => f.write_str("architecture()"),
            BackendCall::Arch => f.write_str("arch()"),
        }
    }
}

/// A parsed trace: its header and call records in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trace
{
    /// The header line.
    pub header: TraceHeader,
    /// Every call record, `seq` equal to its index.
    pub records: Vec<TraceRecord>,
}

impl Trace
{
    /// Parse a JSONL trace from `reader`.
    ///
    /// # Errors
    ///
    /// [`ReplayError::Io`] if reading fails, [`ReplayError::Parse`] for a line that is not
    /// a trace line, [`ReplayError::Header`] if the first line is not the only header,
    /// [`ReplayError::Version`] for another format version, and
    /// [`ReplayError::Sequence`] for a call out of order.
    pub fn from_reader(reader: impl BufRead) -> Result<Self, ReplayError>
    {
        let mut header = None;
        let mut records = Vec::new();
        for (index, line) in reader.lines().enumerate() {
            let number = index + 1;
            let line = line.map_err(|err| ReplayError::Io(err.to_string()))?;
            if line.trim().is_empty() {
                continue;
            }
            let parsed: TraceLine = serde_json::from_str(&line).map_err(|err| ReplayError::Parse {
                line: number,
                message: err.to_string(),
            })?;
            match (parsed, &header) {
                (TraceLine::Header(found), None) => {
                    if found.version != TRACE_FORMAT_VERSION {
                        return Err(ReplayError::Version { found: found.version });
                    }
                    header = Some(found);
                }
                (TraceLine::Header(_), Some(_)) => {
                    return Err(ReplayError::Header {
                        line: number,
                        expected: "a call record, not a second header",
                    });
                }
                (TraceLine::Call(_), None) => {
                    return Err(ReplayError::Header {
                        line: number,
                        expected: "the trace header",
                    });
                }
                (TraceLine::Call(record), Some(_)) => {
                    let expected = records.len() as u64;
                    if record.seq != expected {
                        return Err(ReplayError::Sequence {
                            line: number,
                            expected,
                            found: record.seq,
                        });
                    }
                    records.push(*record);
                }
            }
        }
        let header = header.ok_or(ReplayError::Header {
            line: 1,
            expected: "the trace header",
        })?;
        Ok(Self { header, records })
    }

    /// Parse the JSONL trace in the file at `path`.
    ///
    /// # Errors
    ///
    /// [`ReplayError::Io`] if the file cannot be opened, otherwise as for
    /// [`from_reader`](Self::from_reader).
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, ReplayError>
    {
        let path = path.as_ref();
        let file = File::open(path).map_err(|err| ReplayError::Io(format!("{}: {err}", path.display())))?;
        Self::from_reader(BufReader::new(file))
    }

    /// Serialize this trace back to JSONL, one line per header and record.
    ///
    /// # Errors
    ///
    /// An [`io::Error`] if a line cannot be serialized.
    pub fn to_jsonl(&self) -> io::Result<String>
    {
        let mut out = serde_json::to_string(&TraceLine::Header(self.header.clone())).map_err(io::Error::other)?;
        out.push('\n');
        for record in &self.records {
            let line = TraceLine::Call(Box::new(record.clone()));
            out.push_str(&serde_json::to_string(&line).map_err(io::Error::other)?);
            out.push('\n');
        }
        Ok(out)
    }
}

struct ReplayState
{
    records: Vec<TraceRecord>,
    next: usize,
    divergence: Option<ReplayDivergence>,
}

impl ReplayState
{
    /// Take the next record if it matches `actual`; record and return the divergence
    /// otherwise.
    fn take(&mut self, actual: BackendCall) -> Result<TraceResult, BackendError>
    {
        if let Some(divergence) = &self.divergence {
            return Err(BackendError::InvalidState(divergence.to_string()));
        }
        let seq = self.next as u64;
        match self.records.get(self.next) {
            Some(record) if calls_match(&record.call, &actual) => {
                self.next += 1;
                Ok(record.result.clone())
            }
            expected => {
                let expected = expected.map(|record| CallSummary(record.call.clone()));
                Err(self.diverge(ReplayDivergence {
                    seq,
                    actual: CallSummary(actual),
                    expected,
                    detail: None,
                }))
            }
        }
    }

    /// Whether the next record is a `thread_name` call, or the replay has diverged (so
    /// that the call reports the divergence).
    fn next_is_thread_name(&self) -> bool
    {
        self.next_is(|call| matches!(call, BackendCall::ThreadName { .. }))
    }

    /// Whether the next record's call satisfies `is`, or the replay has diverged (so that
    /// the call reports the divergence).
    fn next_is(&self, is: impl Fn(&BackendCall) -> bool) -> bool
    {
        self.divergence.is_some() || self.records.get(self.next).is_some_and(|record| is(&record.call))
    }

    fn diverge(&mut self, divergence: ReplayDivergence) -> BackendError
    {
        tracing::error!(%divergence, "backend replay diverged");
        let error = BackendError::InvalidState(divergence.to_string());
        self.divergence.get_or_insert(divergence);
        error
    }

    /// A recorded `Ok` result whose payload does not fit the method that matched it.
    fn malformed(&mut self, actual: BackendCall, detail: String) -> BackendError
    {
        let seq = (self.next as u64).saturating_sub(1);
        let expected = self
            .records
            .get(self.next.saturating_sub(1))
            .map(|record| CallSummary(record.call.clone()));
        self.diverge(ReplayDivergence {
            seq,
            actual: CallSummary(actual),
            expected,
            detail: Some(detail),
        })
    }
}

/// Whether the engine's `actual` call is the recorded `expected` one (see the
/// [module documentation](self) for the two relaxations).
fn calls_match(expected: &BackendCall, actual: &BackendCall) -> bool
{
    match (expected, actual) {
        (BackendCall::Launch { .. }, BackendCall::Launch { .. }) => true,
        (BackendCall::Wait { timeout: recorded }, BackendCall::Wait { timeout }) => recorded.is_some() == timeout.is_some(),
        _ => expected == actual,
    }
}

/// Inspects a [`ReplayBackend`] after the engine has taken ownership
/// of it.
#[derive(Clone)]
pub struct ReplayHandle
{
    state: Arc<Mutex<ReplayState>>,
}

impl fmt::Debug for ReplayHandle
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        let state = lock(&self.state);
        f.debug_struct("ReplayHandle")
            .field("next", &state.next)
            .field("len", &state.records.len())
            .field("divergence", &state.divergence)
            .finish()
    }
}

impl ReplayHandle
{
    /// The first call that did not match the trace, if any.
    #[must_use]
    pub fn divergence(&self) -> Option<ReplayDivergence>
    {
        lock(&self.state).divergence.clone()
    }

    /// How many recorded calls have not been made yet.
    #[must_use]
    pub fn remaining(&self) -> usize
    {
        let state = lock(&self.state);
        state.records.len().saturating_sub(state.next)
    }

    /// Check that the replay followed the trace to its end.
    ///
    /// # Errors
    ///
    /// [`ReplayError::Diverged`] if any call diverged, otherwise
    /// [`ReplayError::Unconsumed`] if recorded calls were never made.
    pub fn finish(&self) -> Result<(), ReplayError>
    {
        let state = lock(&self.state);
        if let Some(divergence) = &state.divergence {
            return Err(ReplayError::Diverged(Box::new(divergence.clone())));
        }
        match state.records.get(state.next) {
            None => Ok(()),
            Some(record) => Err(ReplayError::Unconsumed {
                seq: record.seq,
                remaining: state.records.len() - state.next,
                next: Box::new(CallSummary(record.call.clone())),
            }),
        }
    }
}

fn lock(state: &Mutex<ReplayState>) -> MutexGuard<'_, ReplayState>
{
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// [`Backend`] that answers every call from a recorded trace (see the
/// [module documentation](self)).
pub struct ReplayBackend
{
    architecture: Architecture,
    state: Arc<Mutex<ReplayState>>,
}

impl std::fmt::Debug for ReplayBackend
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        // The trace can be large: show the position in it, not the records.
        let state = lock(&self.state);
        f.debug_struct("ReplayBackend")
            .field("architecture", &self.architecture)
            .field("next", &state.next)
            .field("len", &state.records.len())
            .field("divergence", &state.divergence)
            .finish()
    }
}

impl ReplayBackend
{
    /// Replay `trace`.
    #[must_use]
    pub fn new(trace: Trace) -> Self
    {
        Self {
            architecture: trace.header.architecture.to_architecture(),
            state: Arc::new(Mutex::new(ReplayState {
                records: trace.records,
                next: 0,
                divergence: None,
            })),
        }
    }

    /// Replay the JSONL trace read from `reader`.
    ///
    /// # Errors
    ///
    /// As for [`Trace::from_reader`].
    pub fn from_reader(reader: impl BufRead) -> Result<Self, ReplayError>
    {
        Trace::from_reader(reader).map(Self::new)
    }

    /// Replay the JSONL trace in the file at `path`.
    ///
    /// # Errors
    ///
    /// As for [`Trace::from_file`].
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, ReplayError>
    {
        Trace::from_file(path).map(Self::new)
    }

    /// A handle that inspects this replay after the backend is moved into a session.
    #[must_use]
    pub fn handle(&self) -> ReplayHandle
    {
        ReplayHandle {
            state: Arc::clone(&self.state),
        }
    }

    fn take(&self, call: BackendCall) -> Result<TraceResult, BackendError>
    {
        lock(&self.state).take(call)
    }

    /// Answer `call` with its recorded result, converted by `convert`.
    fn answer<T>(&self, call: BackendCall, convert: impl FnOnce(BackendOutcome) -> Result<T, String>) -> BackendResult<T>
    {
        match self.take(call.clone())? {
            TraceResult::Err(error) => Err(error.into()),
            TraceResult::Ok(outcome) => convert(outcome).map_err(|detail| lock(&self.state).malformed(call, detail)),
        }
    }

    fn unit(&self, call: BackendCall) -> BackendResult<()>
    {
        self.answer(call, |outcome| match outcome {
            BackendOutcome::Unit => Ok(()),
            other => Err(wrong_kind("unit", &other)),
        })
    }
}

fn wrong_kind(expected: &str, found: &BackendOutcome) -> String
{
    format!("expected a {expected} result, found {found:?}")
}

impl Backend for ReplayBackend
{
    fn launch(&mut self, spec: &LaunchSpec) -> BackendResult<ProcessId>
    {
        let call = BackendCall::Launch {
            spec: TraceLaunchSpec::from(spec),
        };
        self.answer(call, |outcome| match outcome {
            BackendOutcome::ProcessId(pid) => Ok(ProcessId::new(pid)),
            other => Err(wrong_kind("process id", &other)),
        })
    }

    fn attach(&mut self, pid: ProcessId) -> BackendResult<()>
    {
        self.unit(BackendCall::Attach {
            pid: process_id_raw(pid),
        })
    }

    fn detach(&mut self, mode: DetachMode) -> BackendResult<()>
    {
        self.unit(BackendCall::Detach { mode: mode.into() })
    }

    fn hold_attached_on_drop(&mut self)
    {
        // Infallible: a divergence is kept for `ReplayHandle::finish`.
        let _ = self.unit(BackendCall::HoldAttachedOnDrop);
    }

    fn kill(&mut self) -> BackendResult<()>
    {
        self.unit(BackendCall::Kill)
    }

    fn wait(&mut self, timeout: Option<Duration>) -> BackendResult<Option<StopEvent>>
    {
        let call = BackendCall::Wait {
            timeout: timeout.map(TraceDuration::from),
        };
        self.answer(call, |outcome| match outcome {
            BackendOutcome::StopEvent(event) => Ok(event.map(StopEvent::from)),
            other => Err(wrong_kind("stop event", &other)),
        })
    }

    fn resume(&mut self, request: &ResumeRequest) -> BackendResult<()>
    {
        self.unit(BackendCall::Resume {
            request: TraceResumeRequest::from(request),
        })
    }

    fn interrupt(&mut self) -> BackendResult<()>
    {
        self.unit(BackendCall::Interrupt)
    }

    fn threads(&mut self) -> BackendResult<Vec<ThreadId>>
    {
        self.answer(BackendCall::Threads, |outcome| match outcome {
            BackendOutcome::Threads(threads) => Ok(threads.into_iter().map(ThreadId::new).collect()),
            other => Err(wrong_kind("thread list", &other)),
        })
    }

    /// The recorded name; `None` without taking a record when the next record is not a
    /// `thread_name` call (a trace recorded before names were read).
    fn thread_name(&mut self, thread: ThreadId) -> BackendResult<Option<String>>
    {
        if !lock(&self.state).next_is_thread_name() {
            return Ok(None);
        }
        self.answer(BackendCall::ThreadName { thread: thread.raw() }, |outcome| match outcome {
            BackendOutcome::ThreadName(name) => Ok(name),
            other => Err(wrong_kind("thread name", &other)),
        })
    }

    /// The recorded events; none without taking a record when the next record is not a
    /// `pending_stops` call (a trace recorded before queued stops were read).
    fn pending_stops(&mut self) -> BackendResult<Vec<StopEvent>>
    {
        if !lock(&self.state).next_is(|call| matches!(call, BackendCall::PendingStops)) {
            return Ok(Vec::new());
        }
        self.answer(BackendCall::PendingStops, |outcome| match outcome {
            BackendOutcome::PendingStops(events) => Ok(events.into_iter().map(StopEvent::from).collect()),
            other => Err(wrong_kind("pending stops", &other)),
        })
    }

    fn read_registers(&mut self, thread: ThreadId) -> BackendResult<Registers>
    {
        self.answer(BackendCall::ReadRegisters { thread: thread.raw() }, |outcome| match outcome {
            BackendOutcome::Registers(registers) => Registers::try_from(registers),
            other => Err(wrong_kind("register set", &other)),
        })
    }

    fn write_registers(&mut self, thread: ThreadId, registers: &Registers) -> BackendResult<()>
    {
        self.unit(BackendCall::WriteRegisters {
            thread: thread.raw(),
            registers: TraceRegisters::from(registers),
        })
    }

    fn read_memory(&mut self, address: Address, len: usize) -> BackendResult<Vec<u8>>
    {
        let call = BackendCall::ReadMemory {
            address: address.value(),
            len,
        };
        self.answer(call, |outcome| match outcome {
            BackendOutcome::Bytes(hex) => decode_hex(&hex),
            other => Err(wrong_kind("byte buffer", &other)),
        })
    }

    fn write_memory(&mut self, address: Address, data: &[u8]) -> BackendResult<()>
    {
        self.unit(BackendCall::WriteMemory {
            address: address.value(),
            data: encode_hex(data),
        })
    }

    fn memory_regions(&mut self) -> BackendResult<Vec<MemoryRegion>>
    {
        self.answer(BackendCall::MemoryRegions, |outcome| match outcome {
            BackendOutcome::MemoryRegions(regions) => {
                regions.into_iter().map(MemoryRegion::try_from).collect::<Result<_, _>>()
            }
            other => Err(wrong_kind("memory region list", &other)),
        })
    }

    fn images(&mut self) -> BackendResult<Vec<LoadedImage>>
    {
        self.answer(BackendCall::Images, |outcome| match outcome {
            BackendOutcome::Images(images) => images.into_iter().map(LoadedImage::try_from).collect::<Result<_, _>>(),
            other => Err(wrong_kind("image list", &other)),
        })
    }

    fn image_load_notifier(&mut self) -> BackendResult<Option<ImageLoadNotifier>>
    {
        self.answer(BackendCall::ImageLoadNotifier, |outcome| match outcome {
            BackendOutcome::ImageLoadNotifier(notifier) => Ok(notifier.map(ImageLoadNotifier::from)),
            other => Err(wrong_kind("image-load notifier", &other)),
        })
    }

    fn watchpoint_slots(&mut self) -> BackendResult<usize>
    {
        self.answer(BackendCall::WatchpointSlots, |outcome| match outcome {
            BackendOutcome::WatchpointSlots(slots) => Ok(slots),
            other => Err(wrong_kind("watchpoint slot count", &other)),
        })
    }

    fn set_watchpoints(&mut self, watchpoints: &[HardwareWatchpoint]) -> BackendResult<()>
    {
        self.unit(BackendCall::SetWatchpoints {
            watchpoints: watchpoints.iter().map(TraceWatchpoint::from).collect(),
        })
    }

    fn hardware_breakpoint_slots(&mut self) -> BackendResult<usize>
    {
        self.answer(BackendCall::HardwareBreakpointSlots, |outcome| match outcome {
            BackendOutcome::HardwareBreakpointSlots(slots) => Ok(slots),
            other => Err(wrong_kind("hardware breakpoint slot count", &other)),
        })
    }

    fn set_hardware_breakpoints(&mut self, addresses: &[Address]) -> BackendResult<()>
    {
        self.unit(BackendCall::SetHardwareBreakpoints {
            addresses: addresses.iter().map(|address| address.value()).collect(),
        })
    }

    fn architecture(&self) -> Architecture
    {
        // Infallible: on divergence answer with the header's architecture, and keep the
        // divergence for `ReplayHandle::finish`.
        self.answer(BackendCall::Architecture, |outcome| match outcome {
            BackendOutcome::Architecture(architecture) => Ok(architecture.to_architecture()),
            other => Err(wrong_kind("architecture", &other)),
        })
        .unwrap_or(self.architecture)
    }

    fn arch(&self) -> BackendResult<Arc<dyn Arch>>
    {
        self.answer(BackendCall::Arch, |outcome| match outcome {
            BackendOutcome::Arch(arch) => arch.to_arch().map_err(|err| err.to_string()),
            other => Err(wrong_kind("arch", &other)),
        })
    }
}

#[cfg(test)]
mod tests;
