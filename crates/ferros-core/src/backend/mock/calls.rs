use std::time::Duration;

#[cfg(doc)]
use super::MockBackend;
use super::MockRegisters;
#[cfg(doc)]
use crate::backend::Backend;
use crate::backend::{DetachMode, LaunchSpec, ResumeRequest};
use crate::types::{Address, ProcessId, ThreadId};

/// One recorded [`Backend`] method call with its arguments.
///
/// Every call is recorded, including calls that fail. `architecture()` is not recorded
/// (it takes `&self` and is infallible).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MockCall
{
    /// [`Backend::launch`].
    Launch(LaunchSpec),
    /// [`Backend::attach`].
    Attach(ProcessId),
    /// [`Backend::detach`] with its mode.
    Detach(DetachMode),
    /// [`Backend::hold_attached_on_drop`].
    HoldAttachedOnDrop,
    /// [`Backend::kill`].
    Kill,
    /// [`Backend::wait`] with its timeout.
    Wait(Option<Duration>),
    /// [`Backend::resume`].
    Resume(ResumeRequest),
    /// [`Backend::interrupt`].
    Interrupt,
    /// [`Backend::threads`].
    Threads,
    /// [`Backend::thread_name`].
    ThreadName(ThreadId),
    /// [`Backend::pending_stops`].
    PendingStops,
    /// [`Backend::read_registers`].
    ReadRegisters(ThreadId),
    /// [`Backend::write_registers`].
    WriteRegisters
    {
        /// Thread written.
        thread: ThreadId,
        /// Registers passed in.
        registers: MockRegisters,
    },
    /// [`Backend::read_memory`].
    ReadMemory
    {
        /// Start address.
        address: Address,
        /// Number of bytes requested.
        len: usize,
    },
    /// [`Backend::write_memory`].
    WriteMemory
    {
        /// Start address.
        address: Address,
        /// Bytes passed in.
        data: Vec<u8>,
    },
    /// [`Backend::memory_regions`].
    MemoryRegions,
    /// [`Backend::images`].
    Images,
}

impl MockCall
{
    /// The kind of this call, without its arguments.
    #[must_use]
    pub fn kind(&self) -> MockCallKind
    {
        match self {
            Self::Launch(_) => MockCallKind::Launch,
            Self::Attach(_) => MockCallKind::Attach,
            Self::Detach(_) => MockCallKind::Detach,
            Self::HoldAttachedOnDrop => MockCallKind::HoldAttachedOnDrop,
            Self::Kill => MockCallKind::Kill,
            Self::Wait(_) => MockCallKind::Wait,
            Self::Resume(_) => MockCallKind::Resume,
            Self::Interrupt => MockCallKind::Interrupt,
            Self::Threads => MockCallKind::Threads,
            Self::ThreadName(_) => MockCallKind::ThreadName,
            Self::PendingStops => MockCallKind::PendingStops,
            Self::ReadRegisters(_) => MockCallKind::ReadRegisters,
            Self::WriteRegisters { .. } => MockCallKind::WriteRegisters,
            Self::ReadMemory { .. } => MockCallKind::ReadMemory,
            Self::WriteMemory { .. } => MockCallKind::WriteMemory,
            Self::MemoryRegions => MockCallKind::MemoryRegions,
            Self::Images => MockCallKind::Images,
        }
    }
}

/// The kind of a [`MockCall`], used to choose which call [`MockBackend::fail_next`] breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MockCallKind
{
    /// [`Backend::launch`].
    Launch,
    /// [`Backend::attach`].
    Attach,
    /// [`Backend::detach`].
    Detach,
    /// [`Backend::hold_attached_on_drop`].
    HoldAttachedOnDrop,
    /// [`Backend::kill`].
    Kill,
    /// [`Backend::wait`].
    Wait,
    /// [`Backend::resume`].
    Resume,
    /// [`Backend::interrupt`].
    Interrupt,
    /// [`Backend::threads`].
    Threads,
    /// [`Backend::thread_name`].
    ThreadName,
    /// [`Backend::pending_stops`].
    PendingStops,
    /// [`Backend::read_registers`].
    ReadRegisters,
    /// [`Backend::write_registers`].
    WriteRegisters,
    /// [`Backend::read_memory`].
    ReadMemory,
    /// [`Backend::write_memory`].
    WriteMemory,
    /// [`Backend::memory_regions`].
    MemoryRegions,
    /// [`Backend::images`].
    Images,
}
