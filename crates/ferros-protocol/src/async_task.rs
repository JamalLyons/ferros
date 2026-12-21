//! Async runtime tasks and logical async call chains (`async_tasks_list` and
//! `async_backtrace`), built from `ferros_core::AsyncTasks` and `ferros_core::AsyncFrame`.

use serde::{Deserialize, Serialize};

use crate::frame::FrameLocation;
use crate::hex::HexAddress;

/// The scheduling state of one async task (`state` of [`AsyncTask`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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
    /// Any other state reported by a newer engine.
    Other,
}

impl From<ferros_core::AsyncTaskState> for AsyncTaskState
{
    fn from(state: ferros_core::AsyncTaskState) -> Self
    {
        match state {
            ferros_core::AsyncTaskState::Running => Self::Running,
            ferros_core::AsyncTaskState::Scheduled => Self::Scheduled,
            ferros_core::AsyncTaskState::Idle => Self::Idle,
            ferros_core::AsyncTaskState::Complete => Self::Complete,
            _ => Self::Other,
        }
    }
}

/// The root future of an [`AsyncTask`] (`future`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskFuture
{
    /// The future's type name (`app::serve::{async_fn_env#0}`).
    pub type_name: String,
    /// What the future runs: for a coroutine the `async fn` (`app::serve`) or block
    /// (`app::main::{async_block#0}`), otherwise its type name.
    pub function: String,
    /// Where the future is in target memory.
    pub address: HexAddress,
}

impl From<&ferros_core::TaskFuture> for TaskFuture
{
    fn from(future: &ferros_core::TaskFuture) -> Self
    {
        Self {
            type_name: future.type_name.clone(),
            function: future.function.clone(),
            address: HexAddress::from(future.address),
        }
    }
}

/// One live task of an async runtime (`tasks[]` of [`AsyncTasksList`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsyncTask
{
    /// The runtime's task id, unique within the process.
    pub id: u64,
    /// Its scheduling state.
    pub state: AsyncTaskState,
    /// The thread polling it, when one is (`state` is then [`AsyncTaskState::Running`]).
    pub thread_id: Option<u64>,
    /// Where the runtime keeps the task: stable for the task's life.
    pub address: HexAddress,
    /// The future the task runs, while it has one.
    pub future: Option<TaskFuture>,
    /// The task's name, when the runtime keeps one in task memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Where the program spawned the task, when the runtime records it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_location: Option<FrameLocation>,
}

impl From<&ferros_core::AsyncTask> for AsyncTask
{
    fn from(task: &ferros_core::AsyncTask) -> Self
    {
        Self {
            id: task.id,
            state: AsyncTaskState::from(task.state),
            thread_id: task.thread.map(ferros_core::ThreadId::raw),
            address: HexAddress::from(task.address),
            future: task.future.as_ref().map(TaskFuture::from),
            name: task.name.clone(),
            spawn_location: task.spawn_location.as_ref().map(FrameLocation::from),
        }
    }
}

/// The live tasks of the program's async runtime (`async_tasks_list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsyncTasksList
{
    /// The runtime the tasks belong to (`"tokio"`); `null` when no supported runtime is
    /// linked into the program.
    pub runtime: Option<String>,
    /// The live tasks, sorted by [`AsyncTask::id`].
    pub tasks: Vec<AsyncTask>,
    /// Why `tasks` is empty or may be incomplete; absent when every task list found was
    /// read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
    /// The stop generation these tasks were read in; absent when unknown (added after v1
    /// shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<u64>,
}

impl AsyncTasksList
{
    /// Record the stop generation these tasks were read in.
    #[must_use]
    pub fn with_stop(mut self, stop: u64) -> Self
    {
        self.stop = Some(stop);
        self
    }
}

impl From<&ferros_core::AsyncTasks> for AsyncTasksList
{
    fn from(tasks: &ferros_core::AsyncTasks) -> Self
    {
        Self {
            runtime: tasks.runtime.map(str::to_owned),
            tasks: tasks.tasks.iter().map(AsyncTask::from).collect(),
            diagnostic: tasks.diagnostic.clone(),
            stop: None,
        }
    }
}

/// The state of a coroutine frame (`state` of [`AsyncFrame`]), tagged by `kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum CoroutineState
{
    /// Created but not polled yet.
    Unresumed,
    /// Finished.
    Returned,
    /// A poll panicked.
    Panicked,
    /// Suspended at its `index`-th `.await` (or `yield`), counted from zero in source
    /// order.
    Suspended
    {
        /// Which suspension point (`n` of `Suspendn`), counted from zero.
        index: u32,
    },
    /// Any other state reported by a newer engine.
    Other,
}

impl CoroutineState
{
    /// Which suspension point a suspended coroutine waits at, counted from zero; `None`
    /// in any other state.
    #[must_use]
    pub const fn suspend_index(self) -> Option<u32>
    {
        match self {
            Self::Suspended { index } => Some(index),
            _ => None,
        }
    }
}

impl From<ferros_core::CoroutineState> for CoroutineState
{
    fn from(state: ferros_core::CoroutineState) -> Self
    {
        match state {
            ferros_core::CoroutineState::Unresumed => Self::Unresumed,
            ferros_core::CoroutineState::Returned => Self::Returned,
            ferros_core::CoroutineState::Panicked => Self::Panicked,
            ferros_core::CoroutineState::Suspend(index) => Self::Suspended { index },
            _ => Self::Other,
        }
    }
}

/// One coroutine of a logical async call chain (`frames[]` of [`AsyncBacktrace`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsyncFrame
{
    /// 0-based index, innermost first.
    pub index: usize,
    /// The function the coroutine runs (`app::fetch`, or `app::main::{async_block#0}`).
    pub function: String,
    /// The coroutine's type name (`app::fetch::{async_fn_env#0}`).
    pub coroutine_type: String,
    /// The coroutine's state.
    pub state: CoroutineState,
    /// The file and line of the `.await` a suspended coroutine waits at, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub await_location: Option<FrameLocation>,
    /// Where the coroutine is in target memory; absent when held in registers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<HexAddress>,
    /// A thread is polling this coroutine now (the innermost frame of a running task);
    /// absent when `false`. On its first poll such a frame's `state` is still
    /// `unresumed`, so clients label it running instead.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub polling: bool,
}

impl AsyncFrame
{
    /// Build a frame at 0-based `index` from `frame`.
    #[must_use]
    pub fn new(index: usize, frame: &ferros_core::AsyncFrame) -> Self
    {
        Self {
            index,
            function: frame.function.clone(),
            coroutine_type: frame.coroutine_type.clone(),
            state: CoroutineState::from(frame.state),
            await_location: frame.await_location.as_ref().map(FrameLocation::from),
            address: frame.address.map(HexAddress::from),
            polling: frame.polling,
        }
    }
}

/// A task's logical async call chain (`async_backtrace`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsyncBacktrace
{
    /// The task id ([`AsyncTask::id`]).
    pub task_id: u64,
    /// Its coroutine frames, innermost first.
    pub frames: Vec<AsyncFrame>,
}

impl AsyncBacktrace
{
    /// Build a backtrace for `task_id` from `frames` (innermost first).
    #[must_use]
    pub fn new(task_id: u64, frames: &[ferros_core::AsyncFrame]) -> Self
    {
        Self {
            task_id,
            frames: frames
                .iter()
                .enumerate()
                .map(|(index, frame)| AsyncFrame::new(index, frame))
                .collect(),
        }
    }
}
