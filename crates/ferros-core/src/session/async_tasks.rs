//! Async runtime tasks of the stopped program: [`Session::async_tasks`] asks each of
//! [`RUNTIMES`] in turn, and [`Session::async_backtrace`] reads a task's logical async
//! call chain from its root future, as [`Session::async_frames`] does from a variable.
//!
//! Both answers are cached for the current stop ([`AsyncCache`]), as stack traces are:
//! the cache is dropped whenever execution resumes, target memory or registers are
//! written, images change, or the process ends (`Session::invalidate_stack_cache`), and an
//! entry from an earlier stop is never served.
//!
//! The session answers the runtime's questions (stacks, frame variables, memory, the
//! image's types) through [`Target`]; see [`crate::async_rt`] for how a runtime reads its
//! tasks.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::Arc;

use super::Session;
use super::async_frames::AsyncFrame;
use super::variables::variable_storage;
use crate::async_rt::{self, AsyncTask, AsyncTaskState, AsyncTasks, FrameValue, RUNTIMES, Target};
use crate::error::{DebuggerError, Result};
use crate::symbols::BinaryImage;
use crate::types::{Address, ThreadId};
use crate::values::FormatOptions;
use crate::values::format::ValueFormatter;
use crate::values::path::Place;
use crate::values::scope::function_type_params;
use crate::values::types::{DieOffset, TypeId};

/// The most frames of one thread a runtime reads.
const MAX_FRAMES: usize = 256;

/// The async tasks and task backtraces read in one stop.
#[derive(Debug, Default)]
pub(super) struct AsyncCache
{
    /// The [`Session::stop_generation`] the entries were read in.
    stop_generation: u64,
    tasks: Option<AsyncTasks>,
    /// Task backtraces, by task id.
    backtraces: HashMap<u64, Vec<AsyncFrame>>,
}

impl AsyncCache
{
    /// Drop every entry.
    pub(super) fn clear(&mut self)
    {
        self.tasks = None;
        self.backtraces.clear();
    }

    /// The cache for the stop numbered `stop_generation`, first dropping an earlier
    /// stop's entries.
    fn current(&mut self, stop_generation: u64) -> &mut Self
    {
        if self.stop_generation != stop_generation {
            self.stop_generation = stop_generation;
            self.clear();
        }
        self
    }
}

impl Session
{
    /// The live tasks of the async runtime linked into the program (stable Tokio 1.23+
    /// today), read from target memory without running target code, ordered by id. When
    /// no supported runtime is linked, or none is running, the result has no tasks and
    /// [`AsyncTasks::diagnostic`] says why.
    ///
    /// Cached for the current stop: a second call reads nothing from the target until
    /// execution resumes, target memory or registers are written, or images change.
    ///
    /// # Errors
    ///
    /// A state error unless stopped.
    pub fn async_tasks(&mut self) -> Result<AsyncTasks>
    {
        self.require_stopped()?;
        if let Some(tasks) = &self.async_cache.current(self.stop_generation).tasks {
            return Ok(tasks.clone());
        }
        self.load_images()?;
        let tasks = async_rt::discover(&mut SessionTarget { session: self }, &RUNTIMES);
        self.async_cache.current(self.stop_generation).tasks = Some(tasks.clone());
        Ok(tasks)
    }

    /// The logical async call chain of the task numbered `task` ([`AsyncTask::id`]) in
    /// [`Self::async_tasks`] of the current stop: one frame per coroutine its root future
    /// awaits, innermost first, ending with the root's own, as [`Self::async_frames`]
    /// reports, with the innermost frame of a running task marked
    /// [`AsyncFrame::polling`]. Empty when the task has no future or it is not a coroutine. Read a frame's
    /// variables with [`Self::async_frame_variables`].
    ///
    /// Cached for the current stop as [`Self::async_tasks`] is, so the frames of two calls
    /// in one stop are equal.
    ///
    /// # Errors
    ///
    /// A state error unless stopped, and [`DebuggerError::InvalidArgument`] when the
    /// current stop has no task numbered `task`.
    pub fn async_backtrace(&mut self, task: u64) -> Result<Vec<AsyncFrame>>
    {
        self.require_stopped()?;
        if let Some(frames) = self.async_cache.current(self.stop_generation).backtraces.get(&task) {
            return Ok(frames.clone());
        }
        let tasks = self.async_tasks()?;
        let Some(found) = tasks.tasks.iter().find(|candidate| candidate.id == task) else {
            return Err(DebuggerError::InvalidArgument(format!(
                "no async task {task} in the current stop"
            )));
        };
        let frames = self.task_frames(found)?;
        self.async_cache
            .current(self.stop_generation)
            .backtraces
            .insert(task, frames.clone());
        Ok(frames)
    }

    /// The logical async call chain of `task`'s root future, read from the target.
    fn task_frames(&mut self, task: &AsyncTask) -> Result<Vec<AsyncFrame>>
    {
        let Some(future) = &task.future else {
            return Ok(Vec::new());
        };
        let (image, place) = future.place();
        let Some(image) = self.symbols.image_by_id(image) else {
            return Ok(Vec::new());
        };
        let mut frames = self.async_frames_at(&image, place)?;
        // The innermost coroutine of a running task is the one being polled.
        if task.state == AsyncTaskState::Running
            && let Some(innermost) = frames.first_mut()
        {
            innermost.polling = true;
        }
        Ok(frames)
    }
}

/// The stopped session as a runtime reads it.
struct SessionTarget<'s>
{
    session: &'s mut Session,
}

impl Target for SessionTarget<'_>
{
    fn images(&mut self) -> Vec<Arc<BinaryImage>>
    {
        let addresses = self.session.images_with_debug_info().unwrap_or_default();
        addresses
            .into_iter()
            .filter_map(|address| self.session.symbols.image_for_address(address))
            .filter(|image| image.has_debug_info())
            .collect()
    }

    fn threads(&mut self) -> Vec<ThreadId>
    {
        self.session.threads().unwrap_or_default()
    }

    fn frame_functions(&mut self, thread: ThreadId) -> Vec<Option<String>>
    {
        self.session
            .stack_trace_for(thread, MAX_FRAMES)
            .unwrap_or_default()
            .into_iter()
            .map(|frame| frame.symbol.map(|symbol| symbol.display_name().to_owned()))
            .collect()
    }

    fn frame_values(&mut self, thread: ThreadId, index: usize) -> Vec<FrameValue>
    {
        let variables = self.session.frame_variables_for(thread, index).unwrap_or_default();
        variables
            .iter()
            .filter_map(|variable| {
                let (image, ty) = self.session.variable_type(variable)?;
                let storage = variable_storage(variable).ok()?;
                Some(FrameValue {
                    name: variable.name.clone(),
                    image,
                    place: Place { ty, storage },
                })
            })
            .collect()
    }

    fn read(&mut self, address: Address, len: usize) -> Result<Vec<u8>>
    {
        self.session.read_memory(address, len)
    }

    fn function_type_params(&mut self, image: &Arc<BinaryImage>, address: Address) -> Vec<(String, TypeId)>
    {
        let address = self.session.arch().map_or(address, |arch| arch.strip_pointer_auth(address));
        let Some(file_pc) = image.file_address(address) else {
            return Vec::new();
        };
        let Ok(types) = image.types() else {
            return Vec::new();
        };
        let Ok(Some(frames)) = image.dwarf_frames(file_pc) else {
            return Vec::new();
        };
        function_type_params(&frames)
            .into_iter()
            .filter_map(|(name, offset)| Some((name, types.type_at(DieOffset(offset.0 as u64))?)))
            .collect()
    }

    fn with_formatter(&mut self, image: &Arc<BinaryImage>, f: &mut dyn FnMut(&mut ValueFormatter<'_>))
    {
        self.session
            .with_formatter(image, FormatOptions::default(), &OnceCell::new(), |formatter| f(formatter));
    }
}
