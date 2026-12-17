//! Async runtime tasks of the stopped program: [`Session::async_tasks`] asks each of
//! [`RUNTIMES`] in turn, and [`Session::async_task_frames`] reads a task's logical async
//! call chain from its root future, as [`Session::async_frames`] does from a variable.
//!
//! The session answers the runtime's questions (stacks, frame variables, memory, the
//! image's types) through [`Target`]; see [`crate::async_rt`] for how a runtime reads its
//! tasks.

use std::cell::OnceCell;
use std::sync::Arc;

use super::Session;
use super::async_frames::AsyncFrame;
use super::variables::variable_storage;
use crate::async_rt::{self, AsyncTask, AsyncTasks, FrameValue, RUNTIMES, Target};
use crate::error::Result;
use crate::symbols::BinaryImage;
use crate::types::{Address, ThreadId};
use crate::values::FormatOptions;
use crate::values::format::ValueFormatter;
use crate::values::path::Place;
use crate::values::scope::function_type_params;
use crate::values::types::{DieOffset, TypeId};

/// The most frames of one thread a runtime reads.
const MAX_FRAMES: usize = 256;

impl Session
{
    /// The live tasks of the async runtime linked into the program (stable Tokio 1.x
    /// today), read from target memory without running target code. When no supported
    /// runtime is linked, or none is running, the result has no tasks and
    /// [`AsyncTasks::diagnostic`] says why. Not cached: each call reads the target again.
    ///
    /// # Errors
    ///
    /// A state error unless stopped.
    pub fn async_tasks(&mut self) -> Result<AsyncTasks>
    {
        self.require_stopped()?;
        self.load_images()?;
        Ok(async_rt::discover(&mut SessionTarget { session: self }, &RUNTIMES))
    }

    /// The logical async call chain of `task`, from [`Self::async_tasks`] in the current
    /// stop: one frame per coroutine its root future awaits, innermost first, ending with
    /// the root's own, as [`Self::async_frames`] reports. Empty when the task has no
    /// future or it is not a coroutine.
    ///
    /// # Errors
    ///
    /// A state error unless stopped.
    pub fn async_task_frames(&mut self, task: &AsyncTask) -> Result<Vec<AsyncFrame>>
    {
        self.require_stopped()?;
        let Some(future) = &task.future else {
            return Ok(Vec::new());
        };
        let (image, place) = future.place();
        let Some(image) = self.symbols.image_by_id(image) else {
            return Ok(Vec::new());
        };
        self.async_frames_at(&image, place)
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
