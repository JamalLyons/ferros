//! Versioned JSONL trace schema for [`RecordingBackend`](super::RecordingBackend).
//!
//! Each line of a trace file is one JSON object serialized from [`TraceLine`]:
//!
//! - Line 1 is a [`TraceLine::Header`] carrying [`TRACE_FORMAT_VERSION`] and the backend's
//!   initial [`TraceArchitecture`].
//! - Every subsequent line is a [`TraceLine::Call`] carrying a monotonically increasing
//!   sequence number, the [`BackendCall`] (method and arguments), and its [`TraceResult`]
//!   (return value or [`TraceBackendError`]).
//!
//! Byte buffers (memory reads/writes, build identities, vector registers) are encoded as
//! lowercase hexadecimal strings so traces remain compact, readable, and free of extra
//! encoding dependencies.

mod arch;
mod process;
mod stop;

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

pub use self::arch::{
    TraceArch, TraceArchitecture, TraceDuration, TraceFloatingPointState, TraceRegisters, TraceUndefinedReturnAddress,
};
pub use self::process::{
    TraceBuildIdentity, TraceDetachMode, TraceEnvironment, TraceImageLoadNotifier, TraceImageRole, TraceLaunchSpec,
    TraceLoadedImage, TraceMemoryRegion, TraceProcessGroup, TraceResumeRequest, TraceStdioSpec, TraceThreadAction,
    TraceWatchAccess, TraceWatchpoint,
};
pub use self::stop::{TraceBackendError, TraceFaultCause, TraceFaultKind, TraceStopEvent};
use crate::types::ProcessId;

/// Current version of the JSONL backend trace format.
pub const TRACE_FORMAT_VERSION: u32 = 1;

/// One line in a JSONL backend trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TraceLine
{
    /// File header written once when recording starts.
    Header(TraceHeader),
    /// One recorded [`Backend`](crate::backend::Backend) call and its outcome.
    Call(Box<TraceRecord>),
}

/// Header line written at the start of a backend trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceHeader
{
    /// Format version; currently [`TRACE_FORMAT_VERSION`].
    pub version: u32,
    /// Target or host architecture reported by the backend when recording began.
    pub architecture: TraceArchitecture,
}

/// One recorded [`Backend`](crate::backend::Backend) invocation and its result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceRecord
{
    /// Zero-based sequential call index within the trace.
    pub seq: u64,
    /// The method invoked and its serialized arguments.
    pub call: BackendCall,
    /// The result returned by the inner backend.
    pub result: TraceResult,
}

/// Serializable representation of a [`Backend`](crate::backend::Backend) call and its arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum BackendCall
{
    /// [`Backend::launch`](crate::backend::Backend::launch).
    Launch
    {
        /// Program launch specification.
        spec: TraceLaunchSpec,
    },
    /// [`Backend::attach`](crate::backend::Backend::attach).
    Attach
    {
        /// Process identifier to attach to.
        pid: u32,
    },
    /// [`Backend::detach`](crate::backend::Backend::detach).
    Detach
    {
        /// Detach mode.
        mode: TraceDetachMode,
    },
    /// [`Backend::hold_attached_on_drop`](crate::backend::Backend::hold_attached_on_drop).
    HoldAttachedOnDrop,
    /// [`Backend::kill`](crate::backend::Backend::kill).
    Kill,
    /// [`Backend::wait`](crate::backend::Backend::wait).
    Wait
    {
        /// Optional timeout passed to `wait`.
        timeout: Option<TraceDuration>,
    },
    /// [`Backend::resume`](crate::backend::Backend::resume).
    Resume
    {
        /// Resume request describing per-thread actions and signals.
        request: TraceResumeRequest,
    },
    /// [`Backend::interrupt`](crate::backend::Backend::interrupt).
    Interrupt,
    /// [`Backend::threads`](crate::backend::Backend::threads).
    Threads,
    /// [`Backend::thread_name`](crate::backend::Backend::thread_name). Traces recorded
    /// before this call existed have none; replay then answers `None`.
    ThreadName
    {
        /// Thread identifier.
        thread: u64,
    },
    /// [`Backend::pending_stops`](crate::backend::Backend::pending_stops). Traces
    /// recorded before this call existed have none; replay then answers no events.
    PendingStops,
    /// [`Backend::read_registers`](crate::backend::Backend::read_registers).
    ReadRegisters
    {
        /// Thread identifier.
        thread: u64,
    },
    /// [`Backend::write_registers`](crate::backend::Backend::write_registers).
    WriteRegisters
    {
        /// Thread identifier.
        thread: u64,
        /// Register set written to the thread.
        registers: TraceRegisters,
    },
    /// [`Backend::read_memory`](crate::backend::Backend::read_memory).
    ReadMemory
    {
        /// Start address of the read.
        address: u64,
        /// Number of bytes requested.
        len: usize,
    },
    /// [`Backend::write_memory`](crate::backend::Backend::write_memory).
    WriteMemory
    {
        /// Start address of the write.
        address: u64,
        /// Lowercase hex-encoded bytes written.
        data: String,
    },
    /// [`Backend::memory_regions`](crate::backend::Backend::memory_regions).
    MemoryRegions,
    /// [`Backend::images`](crate::backend::Backend::images).
    Images,
    /// [`Backend::image_load_notifier`](crate::backend::Backend::image_load_notifier).
    ImageLoadNotifier,
    /// [`Backend::watchpoint_slots`](crate::backend::Backend::watchpoint_slots).
    WatchpointSlots,
    /// [`Backend::set_watchpoints`](crate::backend::Backend::set_watchpoints).
    SetWatchpoints
    {
        /// The watchpoints programmed, replacing any before.
        watchpoints: Vec<TraceWatchpoint>,
    },
    /// [`Backend::hardware_breakpoint_slots`](crate::backend::Backend::hardware_breakpoint_slots).
    HardwareBreakpointSlots,
    /// [`Backend::set_hardware_breakpoints`](crate::backend::Backend::set_hardware_breakpoints).
    SetHardwareBreakpoints
    {
        /// The breakpoint addresses programmed, replacing any before.
        addresses: Vec<u64>,
    },
    /// [`Backend::architecture`](crate::backend::Backend::architecture).
    Architecture,
    /// [`Backend::arch`](crate::backend::Backend::arch).
    Arch,
}

/// Serializable representation of a [`BackendResult`](crate::backend::BackendResult).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "value", rename_all = "snake_case")]
pub enum TraceResult
{
    /// Call succeeded with the recorded value.
    Ok(BackendOutcome),
    /// Call failed with the recorded error.
    Err(TraceBackendError),
}

/// Serializable return payload for a successful [`Backend`](crate::backend::Backend) call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum BackendOutcome
{
    /// Unit result `()`.
    Unit,
    /// Process identifier returned by `launch`.
    ProcessId(u32),
    /// Optional stop event returned by `wait`.
    StopEvent(Option<TraceStopEvent>),
    /// Thread identifiers returned by `threads`.
    Threads(Vec<u64>),
    /// Optional thread name returned by `thread_name`.
    ThreadName(Option<String>),
    /// Queued stop events returned by `pending_stops`.
    PendingStops(Vec<TraceStopEvent>),
    /// Register set returned by `read_registers`.
    Registers(TraceRegisters),
    /// Lowercase hex-encoded bytes returned by `read_memory`.
    Bytes(String),
    /// Memory regions returned by `memory_regions`.
    MemoryRegions(Vec<TraceMemoryRegion>),
    /// Loaded images returned by `images`.
    Images(Vec<TraceLoadedImage>),
    /// Optional image-load notifier returned by `image_load_notifier`.
    ImageLoadNotifier(Option<TraceImageLoadNotifier>),
    /// Hardware watchpoint count returned by `watchpoint_slots`.
    WatchpointSlots(usize),
    /// Hardware breakpoint count returned by `hardware_breakpoint_slots`.
    HardwareBreakpointSlots(usize),
    /// Architecture returned by `architecture`.
    Architecture(TraceArchitecture),
    /// Configured architecture descriptor returned by `arch`.
    Arch(TraceArch),
}

/// Encode `bytes` as a lowercase hexadecimal string.
#[must_use]
pub fn encode_hex(bytes: &[u8]) -> String
{
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Decode a hexadecimal string into raw bytes.
///
/// # Errors
///
/// Returns an error message if `hex` has odd length or contains a non-hex character.
pub fn decode_hex(hex: &str) -> Result<Vec<u8>, String>
{
    if !hex.len().is_multiple_of(2) {
        return Err(format!("hex string has odd length {}", hex.len()));
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let (pairs, _) = bytes.as_chunks::<2>();
    for &[hi, lo] in pairs {
        let hi = hex_nibble(hi)?;
        let lo = hex_nibble(lo)?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(byte: u8) -> Result<u8, String>
{
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        other => Err(format!("invalid hex byte 0x{other:02x}")),
    }
}

/// Convert a [`ProcessId`] to its raw `u32` representation for trace serialization.
pub(crate) const fn process_id_raw(pid: ProcessId) -> u32
{
    pid.raw()
}
