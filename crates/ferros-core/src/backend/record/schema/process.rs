//! Serializable process, launch, resume, memory-region, and image types for backend traces.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{decode_hex, encode_hex};
use crate::backend::{
    DetachMode, Environment, HardwareWatchpoint, ImageLoadNotifier, ImageRole, LaunchSpec, LoadedImage, ProcessGroup,
    ResumeRequest, StdioSpec, ThreadAction, WatchAccess,
};
use crate::types::{Address, BuildId, BuildIdentity, MemoryPermissions, MemoryRegion, MemoryRegionId, ThreadId};

/// Serializable representation of [`StdioSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum TraceStdioSpec
{
    /// Inherit the debugger's stream.
    Inherit,
    /// Redirect to the null device.
    Null,
    /// Open the path.
    Path(String),
    /// Duplicate an open descriptor.
    Descriptor(i32),
}

impl From<&StdioSpec> for TraceStdioSpec
{
    fn from(spec: &StdioSpec) -> Self
    {
        match spec {
            StdioSpec::Inherit => Self::Inherit,
            StdioSpec::Null => Self::Null,
            StdioSpec::Path(path) => Self::Path(path.to_string_lossy().into_owned()),
            StdioSpec::Descriptor(fd) => Self::Descriptor(*fd),
        }
    }
}

impl From<TraceStdioSpec> for StdioSpec
{
    fn from(spec: TraceStdioSpec) -> Self
    {
        match spec {
            TraceStdioSpec::Inherit => Self::Inherit,
            TraceStdioSpec::Null => Self::Null,
            TraceStdioSpec::Path(path) => Self::Path(PathBuf::from(path)),
            TraceStdioSpec::Descriptor(fd) => Self::Descriptor(fd),
        }
    }
}

/// Serializable representation of [`Environment`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceEnvironment
{
    /// Whether the debugger's environment is inherited.
    pub inherit: bool,
    /// Explicit environment variable overrides in order.
    pub vars: Vec<(String, String)>,
}

impl From<&Environment> for TraceEnvironment
{
    fn from(env: &Environment) -> Self
    {
        Self {
            inherit: env.inherit,
            vars: env.vars.clone(),
        }
    }
}

impl From<TraceEnvironment> for Environment
{
    fn from(env: TraceEnvironment) -> Self
    {
        Self {
            inherit: env.inherit,
            vars: env.vars,
        }
    }
}

/// Serializable representation of [`ProcessGroup`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceProcessGroup
{
    /// Create a new process group.
    New,
    /// Create a new session and process group.
    NewSession,
}

impl From<ProcessGroup> for TraceProcessGroup
{
    fn from(group: ProcessGroup) -> Self
    {
        match group {
            ProcessGroup::New => Self::New,
            ProcessGroup::NewSession => Self::NewSession,
        }
    }
}

impl From<TraceProcessGroup> for ProcessGroup
{
    fn from(group: TraceProcessGroup) -> Self
    {
        match group {
            TraceProcessGroup::New => Self::New,
            TraceProcessGroup::NewSession => Self::NewSession,
        }
    }
}

/// Serializable representation of [`LaunchSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceLaunchSpec
{
    /// Program path.
    pub program: String,
    /// Program arguments excluding `argv[0]`.
    pub args: Vec<String>,
    /// Environment specification.
    pub env: TraceEnvironment,
    /// Working directory, if specified.
    pub cwd: Option<String>,
    /// Process-group placement, if specified.
    pub process_group: Option<TraceProcessGroup>,
    /// Standard input specification.
    pub stdin: TraceStdioSpec,
    /// Standard output specification.
    pub stdout: TraceStdioSpec,
    /// Standard error specification.
    pub stderr: TraceStdioSpec,
}

impl From<&LaunchSpec> for TraceLaunchSpec
{
    fn from(spec: &LaunchSpec) -> Self
    {
        Self {
            program: spec.program.to_string_lossy().into_owned(),
            args: spec.args.clone(),
            env: TraceEnvironment::from(&spec.env),
            cwd: spec.cwd.as_ref().map(|path| path.to_string_lossy().into_owned()),
            process_group: spec.process_group.map(TraceProcessGroup::from),
            stdin: TraceStdioSpec::from(&spec.stdin),
            stdout: TraceStdioSpec::from(&spec.stdout),
            stderr: TraceStdioSpec::from(&spec.stderr),
        }
    }
}

impl From<TraceLaunchSpec> for LaunchSpec
{
    fn from(spec: TraceLaunchSpec) -> Self
    {
        Self {
            program: PathBuf::from(spec.program),
            args: spec.args,
            env: spec.env.into(),
            cwd: spec.cwd.map(PathBuf::from),
            process_group: spec.process_group.map(ProcessGroup::from),
            stdin: spec.stdin.into(),
            stdout: spec.stdout.into(),
            stderr: spec.stderr.into(),
        }
    }
}

/// Serializable representation of [`DetachMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceDetachMode
{
    /// Resume the target on detach.
    Resume,
    /// Leave the target suspended on detach.
    LeaveSuspended,
}

impl From<DetachMode> for TraceDetachMode
{
    fn from(mode: DetachMode) -> Self
    {
        match mode {
            DetachMode::Resume => Self::Resume,
            DetachMode::LeaveSuspended => Self::LeaveSuspended,
        }
    }
}

impl From<TraceDetachMode> for DetachMode
{
    fn from(mode: TraceDetachMode) -> Self
    {
        match mode {
            TraceDetachMode::Resume => Self::Resume,
            TraceDetachMode::LeaveSuspended => Self::LeaveSuspended,
        }
    }
}

/// Serializable representation of [`HardwareWatchpoint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceWatchpoint
{
    /// First byte watched.
    pub address: u64,
    /// Number of bytes watched.
    pub len: u8,
    /// Which accesses stop.
    pub access: TraceWatchAccess,
}

/// Serializable representation of [`WatchAccess`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceWatchAccess
{
    /// [`WatchAccess::Read`].
    Read,
    /// [`WatchAccess::Write`].
    Write,
    /// [`WatchAccess::ReadWrite`].
    Access,
}

impl From<&HardwareWatchpoint> for TraceWatchpoint
{
    fn from(watchpoint: &HardwareWatchpoint) -> Self
    {
        Self {
            address: watchpoint.address.value(),
            len: watchpoint.len,
            access: match watchpoint.access {
                WatchAccess::Read => TraceWatchAccess::Read,
                WatchAccess::Write => TraceWatchAccess::Write,
                WatchAccess::ReadWrite => TraceWatchAccess::Access,
            },
        }
    }
}

impl From<TraceWatchpoint> for HardwareWatchpoint
{
    fn from(watchpoint: TraceWatchpoint) -> Self
    {
        Self {
            address: Address::new(watchpoint.address),
            len: watchpoint.len,
            access: match watchpoint.access {
                TraceWatchAccess::Read => WatchAccess::Read,
                TraceWatchAccess::Write => WatchAccess::Write,
                TraceWatchAccess::Access => WatchAccess::ReadWrite,
            },
        }
    }
}

/// Serializable representation of [`ThreadAction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceThreadAction
{
    /// Continue execution.
    Continue,
    /// Execute a single instruction.
    Step,
    /// Stay suspended.
    Suspend,
}

impl From<ThreadAction> for TraceThreadAction
{
    fn from(action: ThreadAction) -> Self
    {
        match action {
            ThreadAction::Continue => Self::Continue,
            ThreadAction::Step => Self::Step,
            ThreadAction::Suspend => Self::Suspend,
        }
    }
}

impl From<TraceThreadAction> for ThreadAction
{
    fn from(action: TraceThreadAction) -> Self
    {
        match action {
            TraceThreadAction::Continue => Self::Continue,
            TraceThreadAction::Step => Self::Step,
            TraceThreadAction::Suspend => Self::Suspend,
        }
    }
}

/// Serializable representation of [`ResumeRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceResumeRequest
{
    /// Default action for threads not listed in `thread_actions`.
    pub default_action: TraceThreadAction,
    /// Per-thread action overrides.
    pub thread_actions: Vec<(u64, TraceThreadAction)>,
    /// Signals to deliver to specific threads.
    pub signals: Vec<(u64, i32)>,
    /// Signals to send afresh to specific threads. Absent when there are none, as in
    /// traces recorded before the field existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raised: Vec<(u64, i32)>,
}

impl From<&ResumeRequest> for TraceResumeRequest
{
    fn from(request: &ResumeRequest) -> Self
    {
        Self {
            default_action: request.default_action.into(),
            thread_actions: request
                .thread_actions
                .iter()
                .map(|(thread, action)| (thread.raw(), (*action).into()))
                .collect(),
            signals: request
                .signals
                .iter()
                .map(|(thread, signal)| (thread.raw(), *signal))
                .collect(),
            raised: request
                .raised
                .iter()
                .map(|(thread, signal)| (thread.raw(), *signal))
                .collect(),
        }
    }
}

impl From<TraceResumeRequest> for ResumeRequest
{
    fn from(request: TraceResumeRequest) -> Self
    {
        Self {
            default_action: request.default_action.into(),
            thread_actions: request
                .thread_actions
                .into_iter()
                .map(|(thread, action)| (ThreadId::new(thread), action.into()))
                .collect(),
            signals: request
                .signals
                .into_iter()
                .map(|(thread, signal)| (ThreadId::new(thread), signal))
                .collect(),
            raised: request
                .raised
                .into_iter()
                .map(|(thread, signal)| (ThreadId::new(thread), signal))
                .collect(),
        }
    }
}

/// Serializable representation of [`MemoryRegion`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceMemoryRegion
{
    /// Region identifier.
    pub id: u64,
    /// Inclusive start address.
    pub start: u64,
    /// Exclusive end address.
    pub end: u64,
    /// Permission string (e.g. `"r-x"`).
    pub permissions: String,
    /// Optional region name.
    pub name: Option<String>,
}

impl From<&MemoryRegion> for TraceMemoryRegion
{
    fn from(region: &MemoryRegion) -> Self
    {
        Self {
            id: region.id.raw() as u64,
            start: region.start.value(),
            end: region.end.value(),
            permissions: region.permissions.to_string(),
            name: region.name.clone(),
        }
    }
}

impl TryFrom<TraceMemoryRegion> for MemoryRegion
{
    type Error = String;

    fn try_from(region: TraceMemoryRegion) -> Result<Self, Self::Error>
    {
        let id = usize::try_from(region.id).map_err(|_| format!("memory region id {} overflows usize", region.id))?;
        let permissions = region.permissions.parse::<MemoryPermissions>()?;
        Ok(MemoryRegion::new(
            MemoryRegionId::new(id),
            Address::new(region.start),
            Address::new(region.end),
            permissions,
            region.name,
        ))
    }
}

/// Serializable representation of [`BuildIdentity`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum TraceBuildIdentity
{
    /// Known build id, encoded as lowercase hex.
    Known(String),
    /// Build id could not be read at this stop.
    Unknown,
    /// Image format records no build id.
    Absent,
}

impl From<BuildIdentity> for TraceBuildIdentity
{
    fn from(id: BuildIdentity) -> Self
    {
        match id {
            BuildIdentity::Known(build_id) => Self::Known(encode_hex(build_id.as_bytes())),
            BuildIdentity::Unknown => Self::Unknown,
            BuildIdentity::Absent => Self::Absent,
        }
    }
}

impl TryFrom<TraceBuildIdentity> for BuildIdentity
{
    type Error = String;

    fn try_from(id: TraceBuildIdentity) -> Result<Self, Self::Error>
    {
        match id {
            TraceBuildIdentity::Known(hex) => {
                let bytes = decode_hex(&hex)?;
                let build_id = BuildId::new(&bytes)
                    .ok_or_else(|| format!("invalid build id length {} (expected 1..={})", bytes.len(), BuildId::MAX_LEN))?;
                Ok(Self::Known(build_id))
            }
            TraceBuildIdentity::Unknown => Ok(Self::Unknown),
            TraceBuildIdentity::Absent => Ok(Self::Absent),
        }
    }
}

/// Serializable representation of [`ImageRole`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceImageRole
{
    /// Main executable.
    MainExecutable,
    /// Loaded library or other image.
    Library,
}

impl From<ImageRole> for TraceImageRole
{
    fn from(role: ImageRole) -> Self
    {
        match role {
            ImageRole::MainExecutable => Self::MainExecutable,
            ImageRole::Library => Self::Library,
        }
    }
}

impl From<TraceImageRole> for ImageRole
{
    fn from(role: TraceImageRole) -> Self
    {
        match role {
            TraceImageRole::MainExecutable => Self::MainExecutable,
            TraceImageRole::Library => Self::Library,
        }
    }
}

/// Serializable representation of [`LoadedImage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceLoadedImage
{
    /// Image file path.
    pub path: String,
    /// Runtime load address.
    pub load_address: u64,
    /// Build identity reported at this stop.
    pub build_id: TraceBuildIdentity,
    /// Role of this image in the process.
    pub role: TraceImageRole,
}

impl From<&LoadedImage> for TraceLoadedImage
{
    fn from(image: &LoadedImage) -> Self
    {
        Self {
            path: image.path.to_string_lossy().into_owned(),
            load_address: image.load_address.value(),
            build_id: image.build_id.into(),
            role: image.role.into(),
        }
    }
}

impl TryFrom<TraceLoadedImage> for LoadedImage
{
    type Error = String;

    fn try_from(image: TraceLoadedImage) -> Result<Self, Self::Error>
    {
        Ok(Self {
            path: PathBuf::from(image.path),
            load_address: Address::new(image.load_address),
            build_id: image.build_id.try_into()?,
            role: image.role.into(),
        })
    }
}

/// Serializable representation of [`ImageLoadNotifier`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "address", rename_all = "snake_case")]
pub enum TraceImageLoadNotifier
{
    /// One-shot bootstrap site.
    Bootstrap(u64),
    /// Persistent dynamic-loader notification entry point.
    Notifier(u64),
}

impl From<ImageLoadNotifier> for TraceImageLoadNotifier
{
    fn from(notifier: ImageLoadNotifier) -> Self
    {
        match notifier {
            ImageLoadNotifier::Bootstrap(addr) => Self::Bootstrap(addr.value()),
            ImageLoadNotifier::Notifier(addr) => Self::Notifier(addr.value()),
        }
    }
}

impl From<TraceImageLoadNotifier> for ImageLoadNotifier
{
    fn from(notifier: TraceImageLoadNotifier) -> Self
    {
        match notifier {
            TraceImageLoadNotifier::Bootstrap(addr) => Self::Bootstrap(Address::new(addr)),
            TraceImageLoadNotifier::Notifier(addr) => Self::Notifier(Address::new(addr)),
        }
    }
}
