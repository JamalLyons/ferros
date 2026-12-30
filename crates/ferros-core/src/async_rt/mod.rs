//! Async runtimes: the tasks an executor linked into the program holds, read from target
//! memory and DWARF types without running target code.
//!
//! An [`AsyncRuntime`] knows one executor's layout. [`RUNTIMES`] lists the ones the engine
//! tries, in order; the first that finds itself linked into the program answers. Today
//! that is [`Tokio`] (stable Tokio 1.23 or newer, multi-thread and current-thread schedulers, and
//! `LocalSet`s), which needs no `tokio_unstable` build; a `tokio_unstable` build adds each
//! task's spawn location.
//!
//! A runtime reads the stopped program through [`TaskTarget`], which only the engine
//! builds, so an adapter needs no OS API: stack frames and their variables, memory, and
//! the image's types.
//!
//! When no supported runtime is linked, or one is linked but no thread is running it,
//! discovery returns no tasks and [`AsyncTasks::diagnostic`] says why; that is not an
//! error.
//!
//! A task's root future is its async call chain's outermost coroutine; the
//! `Session::async_backtrace` method reads that chain the way `Session::async_frames`
//! reads one from a variable.

mod tokio;
mod tokio_unstable;

use std::fmt;
use std::sync::Arc;

pub use self::tokio::Tokio;
use crate::symbols::{BinaryImage, ImageId};
use crate::types::{Address, SourceLocation, ThreadId};
use crate::values::format::ValueFormatter;
use crate::values::path::Place;
use crate::values::types::TypeId;

/// The runtimes discovery tries, in order.
pub static RUNTIMES: [&(dyn AsyncRuntime + Sync); 1] = [&Tokio];

/// One async executor's task layout: how to find its live tasks in a stopped program.
///
/// Implementations live in this crate: [`TaskTarget`], the stopped program they read,
/// is built only by the engine.
pub trait AsyncRuntime: fmt::Debug
{
    /// The runtime's name (`tokio`).
    fn name(&self) -> &'static str;

    /// The runtime's live tasks in the stopped program `target`, or `None` when the
    /// runtime is not linked into it (so the next runtime is tried).
    fn discover(&self, target: &mut TaskTarget<'_>) -> Option<AsyncTasks>;
}

/// What a runtime's task discovery found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct AsyncTasks
{
    /// The runtime the tasks belong to ([`AsyncRuntime::name`]); `None` when no
    /// supported runtime is linked into the program.
    pub runtime: Option<&'static str>,
    /// The live tasks, sorted by [`AsyncTask::id`].
    pub tasks: Vec<AsyncTask>,
    /// Why `tasks` is empty or may be incomplete, for a user: no supported runtime is
    /// linked, none is running, or a task list could not be read. `None` when every task
    /// list found was read.
    pub diagnostic: Option<String>,
}

/// The scheduling state of one task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AsyncTaskState
{
    /// A thread is polling the task's future now.
    Running,
    /// Woken and waiting in a run queue to be polled.
    Scheduled,
    /// Waiting to be woken: its future returned `Poll::Pending`, or it was never woken.
    Idle,
    /// Its future finished (or panicked, or the task was cancelled) and the runtime has
    /// not released it yet.
    Complete,
}

impl fmt::Display for AsyncTaskState
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.write_str(match self {
            Self::Running => "running",
            Self::Scheduled => "scheduled",
            Self::Idle => "idle",
            Self::Complete => "complete",
        })
    }
}

/// One live task of an async runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AsyncTask
{
    /// The runtime's task id (Tokio's `tokio::task::Id`), unique within the process.
    pub id: u64,
    /// Its scheduling state.
    pub state: AsyncTaskState,
    /// The thread polling it, when one is (`state` is then [`AsyncTaskState::Running`]).
    pub thread: Option<ThreadId>,
    /// Where the runtime keeps the task (Tokio's task header): stable for the task's
    /// life, so it identifies the task across stops as `id` does.
    pub address: Address,
    /// The future the task runs, while it has one: `None` once it completed, or when its
    /// type is not in the debug information.
    pub future: Option<TaskFuture>,
    /// The task's name, when the runtime keeps one in task memory. Always `None` for
    /// Tokio 1.x, which gives a name (`task::Builder::name`) only to the task's `tracing`
    /// span.
    pub name: Option<String>,
    /// Where the program spawned the task (the caller of `tokio::spawn`), when the runtime
    /// records it: Tokio does only when built with `--cfg tokio_unstable`.
    pub spawn_location: Option<SourceLocation>,
}

/// The root future of an [`AsyncTask`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TaskFuture
{
    /// The future's type name (`app::serve::{async_fn_env#0}`).
    pub type_name: String,
    /// What the future runs: for a coroutine the `async fn` (`app::serve`) or block
    /// (`app::main::{async_block#0}`), otherwise its type name.
    pub function: String,
    /// Where the future is in target memory.
    pub address: Address,
    /// The image whose types describe it, and its type there.
    pub(crate) image: ImageId,
    pub(crate) ty: TypeId,
}

impl TaskFuture
{
    /// The future as a place in its image's types.
    pub(crate) fn place(&self) -> (ImageId, Place)
    {
        (
            self.image,
            Place {
                ty: self.ty,
                storage: crate::values::path::Storage::Memory(self.address),
            },
        )
    }
}

/// The stopped program as an [`AsyncRuntime`] reads it. Only the engine builds one.
pub struct TaskTarget<'a>
{
    inner: &'a mut dyn Target,
}

impl fmt::Debug for TaskTarget<'_>
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.debug_struct("TaskTarget").finish_non_exhaustive()
    }
}

impl<'a> TaskTarget<'a>
{
    pub(crate) fn new(inner: &'a mut dyn Target) -> Self
    {
        Self { inner }
    }

    pub(crate) fn target(&mut self) -> &mut dyn Target
    {
        self.inner
    }
}

/// One variable of a stack frame, typed in its image.
pub(crate) struct FrameValue
{
    pub(crate) name: String,
    pub(crate) image: Arc<BinaryImage>,
    pub(crate) place: Place,
}

/// What the engine answers about a stopped program for task discovery.
pub(crate) trait Target
{
    /// The images with debug information: the main executable first.
    fn images(&mut self) -> Vec<Arc<BinaryImage>>;
    /// The process's threads.
    fn threads(&mut self) -> Vec<ThreadId>;
    /// The function name of each frame of `thread`'s stack, innermost first (`None` for
    /// a frame without a symbol).
    fn frame_functions(&mut self, thread: ThreadId) -> Vec<Option<String>>;
    /// The readable arguments and locals of frame `index` of `thread`.
    fn frame_values(&mut self, thread: ThreadId, index: usize) -> Vec<FrameValue>;
    /// `len` bytes of target memory at `address`.
    fn read(&mut self, address: Address, len: usize) -> crate::error::Result<Vec<u8>>;
    /// The generic type parameters of the function whose code holds `address`, typed in
    /// `image`; empty when that function is in another image or has none.
    fn function_type_params(&mut self, image: &Arc<BinaryImage>, address: Address) -> Vec<(String, TypeId)>;
    /// Run `f` with a value formatter over `image`'s types.
    fn with_formatter(&mut self, image: &Arc<BinaryImage>, f: &mut dyn FnMut(&mut ValueFormatter<'_>));
}

/// Discover the tasks of the first of `runtimes` linked into `target`.
pub(crate) fn discover(target: &mut dyn Target, runtimes: &[&(dyn AsyncRuntime + Sync)]) -> AsyncTasks
{
    let mut target = TaskTarget::new(target);
    for runtime in runtimes {
        if let Some(mut found) = runtime.discover(&mut target) {
            found.tasks.sort_by_key(|task| task.id);
            return found;
        }
    }
    let names: Vec<&str> = runtimes.iter().map(|runtime| runtime.name()).collect();
    AsyncTasks {
        runtime: None,
        tasks: Vec::new(),
        diagnostic: Some(format!(
            "no supported async runtime is linked into the program (supported: {})",
            names.join(", ")
        )),
    }
}
