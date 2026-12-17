//! Stop-scoped handles: the DAP `threadId`s of parked async tasks, `frameId`s, and
//! `variablesReference`s of the current stop.
//!
//! Every id is a positive `i64` from a monotonic counter that is never reset, so an id
//! handed out before a resume is never reused for something else. Parked async task
//! `threadId`s are allocated from a disjoint range starting at [`ASYNC_THREAD_ID_BASE`]
//! (within the positive JSON safe-integer range `< 2^53`) and skip any id already used by
//! an OS thread in the current stop. The table belongs to one engine stop, named by the
//! controller's `stop_generation`: [`Handles::enter_stop`] forgets every id when that
//! number changed, which also covers internal stops that publish no event, and the server
//! calls [`Handles::invalidate`] on each resume and end of the process. The generation
//! the ids are filed under is the one the controller stamped on the read they were made
//! from ([`Handles::served_in`]), not one sampled in an earlier request, so a stop
//! landing between the two cannot file them under the wrong stop. An id from an earlier
//! stop is answered with a `stale_handle` error, never with the current stop's data. The
//! engine's value handles end at the next stop too, so a `Node` reference that somehow
//! outlived its stop would still fail in the engine.

use std::collections::{HashMap, HashSet};

use ferros_core::values::{ChildKind, ValueHandle};
use ferros_core::{AsyncFrame, ThreadId};
use ferros_protocol::dap::Variable;
use ferros_protocol::dap::events::core_thread;

/// Base for synthetic DAP `threadId`s assigned to parked async tasks.
///
/// Kept in the positive JSON safe-integer range (`< 2^53`) for JavaScript/Lua DAP clients
/// (VS Code, Zed, nvim-dap) and above typical OS thread ids; allocation also skips any id
/// already used by an OS thread in the current stop.
pub(super) const ASYNC_THREAD_ID_BASE: i64 = 1 << 40;

/// What a DAP `threadId` names: an OS thread or a parked async task of the current stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ThreadRef
{
    /// A real OS thread (`ThreadId`).
    Os(ThreadId),
    /// A parked async runtime task (`AsyncTask::id`).
    AsyncTask(u64),
}

/// What a frame id names: an OS stack frame or an async coroutine frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrameRef
{
    /// A frame of an OS thread, as `Session::stack_trace_for` numbers it.
    Os
    {
        /// The frame's OS thread.
        thread: ThreadId,
        /// Its index, innermost first, inline frames included.
        index: usize,
    },
    /// A coroutine frame of a parked async task, as `Session::async_backtrace` numbers it.
    Async
    {
        /// The runtime task id (`AsyncTask::id`).
        task_id: u64,
        /// Its index, innermost first.
        index: usize,
    },
}

/// What a `variablesReference` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reference
{
    /// The arguments and locals of a frame (or upvars and locals of an async frame).
    Locals(FrameRef),
    /// The main executable's statics.
    Statics,
    /// The registers of an OS frame.
    Registers
    {
        /// The frame's OS thread.
        thread: ThreadId,
        /// Its index, innermost first.
        index: usize,
    },
    /// The children of a value-tree node.
    Node
    {
        /// The engine's handle of the children.
        handle: ValueHandle,
        /// What the children are.
        kind: ChildKind,
        /// How many children there are.
        count: u64,
    },
}

/// The handles of the current stop.
#[derive(Debug)]
pub(super) struct Handles
{
    /// The next frame or variable reference id handed out.
    next: i64,
    /// The next synthetic DAP `threadId` handed out for a parked async task.
    next_async_thread: i64,
    /// The engine stop the ids belong to, once one was entered.
    generation: Option<u64>,
    /// What the ids of that stop name.
    stop: Stop,
}

/// What the ids of one stop name, and the statics and async frames read in it.
#[derive(Debug, Default)]
struct Stop
{
    frames: HashMap<i64, FrameRef>,
    references: HashMap<i64, Reference>,
    statics: Statics,
    async_tasks: AsyncStop,
}

/// Parked async task thread and frame handles for one stop.
#[derive(Debug, Default)]
struct AsyncStop
{
    /// Synthetic DAP `threadId` -> `AsyncTask::id`.
    threads: HashMap<i64, u64>,
    /// `AsyncTask::id` -> synthetic DAP `threadId`, so repeated `threads` calls in one
    /// stop return the same DAP id for each task.
    thread_by_task: HashMap<u64, i64>,
    /// OS thread DAP ids seen in this stop, kept disjoint from `threads`.
    os_threads: HashSet<i64>,
    /// Async frames fetched in this stop, keyed by `(task_id, index)`.
    frames: HashMap<(u64, usize), AsyncFrame>,
}

/// The statics read in one stop.
#[derive(Debug, Default)]
struct Statics
{
    /// How many the main executable has, once asked.
    total: Option<usize>,
    /// Those already built, by index, so a page asked for again reuses their variables
    /// and child references instead of reading them again.
    built: HashMap<usize, Variable>,
}

impl Default for Handles
{
    fn default() -> Self
    {
        Self {
            next: 1,
            next_async_thread: ASYNC_THREAD_ID_BASE,
            generation: None,
            stop: Stop::default(),
        }
    }
}

impl Handles
{
    /// Forget every handle: the program resumed or ended.
    pub fn invalidate(&mut self)
    {
        self.generation = None;
        self.stop = Stop::default();
    }

    /// Use the table for engine stop `generation`, forgetting every handle of another one.
    pub fn enter_stop(&mut self, generation: u64)
    {
        if self.generation != Some(generation) {
            self.invalidate();
            self.generation = Some(generation);
        }
    }

    /// The engine stop the table's ids belong to, once one was entered.
    #[cfg(test)]
    pub fn generation(&self) -> Option<u64>
    {
        self.generation
    }

    /// Enter stop `generation`, the one a controller read was served in, before filing
    /// the ids made from its answer. `looked_up` is the stop of the ids the request
    /// looked up before the read.
    ///
    /// # Errors
    ///
    /// A `stale_handle` message when the read was served in another stop than
    /// `looked_up`: the program stopped again since those ids were handed out, so the
    /// answer must not be mixed with them.
    pub fn served_in(&mut self, looked_up: Option<u64>, generation: u64) -> Result<(), String>
    {
        self.enter_stop(generation);
        match looked_up {
            Some(stop) if stop != generation => {
                Err("stale_handle: the program stopped again since these ids were handed out".to_owned())
            }
            _ => Ok(()),
        }
    }

    /// How many statics the main executable has, if known in this stop.
    pub fn statics_total(&self) -> Option<usize>
    {
        self.stop.statics.total
    }

    /// Remember how many statics the main executable has.
    pub fn set_statics_total(&mut self, total: usize)
    {
        self.stop.statics.total = Some(total);
    }

    /// The variable of static `index`, if built in this stop.
    pub fn static_variable(&self, index: usize) -> Option<&Variable>
    {
        self.stop.statics.built.get(&index)
    }

    /// Remember the variable of static `index`.
    pub fn set_static_variable(&mut self, index: usize, variable: Variable)
    {
        self.stop.statics.built.insert(index, variable);
    }

    /// The synthetic DAP `threadId` for parked async task `task_id` in the current stop,
    /// reusing the existing id if one was already assigned in this stop and skipping any
    /// id in `os_ids`.
    pub fn async_thread_id(&mut self, task_id: u64, os_ids: &HashSet<i64>) -> i64
    {
        self.stop.async_tasks.os_threads.extend(os_ids.iter().copied());
        if let Some(&id) = self.stop.async_tasks.thread_by_task.get(&task_id) {
            return id;
        }
        while self.stop.async_tasks.os_threads.contains(&self.next_async_thread) {
            self.next_async_thread += 1;
        }
        let id = self.next_async_thread;
        self.next_async_thread += 1;
        self.stop.async_tasks.threads.insert(id, task_id);
        self.stop.async_tasks.thread_by_task.insert(task_id, id);
        id
    }

    /// Resolve a DAP `threadId` in the current stop to an OS thread or a parked async task.
    ///
    /// # Errors
    ///
    /// A `stale_handle` message when `id` is a synthetic async task thread id from an
    /// earlier stop.
    pub fn thread(&self, id: i64) -> Result<ThreadRef, String>
    {
        if let Some(&task_id) = self.stop.async_tasks.threads.get(&id) {
            return Ok(ThreadRef::AsyncTask(task_id));
        }
        if self.stop.async_tasks.os_threads.contains(&id) {
            return Ok(ThreadRef::Os(core_thread(id)));
        }
        if (ASYNC_THREAD_ID_BASE..self.next_async_thread).contains(&id) {
            return Err(format!(
                "stale_handle: async task thread id {id} is not from the current stop"
            ));
        }
        Ok(ThreadRef::Os(core_thread(id)))
    }

    /// Remember an async frame for `(task_id, index)` in the current stop and return a
    /// new DAP `frameId` for it.
    pub fn async_frame_id(&mut self, task_id: u64, index: usize, frame: AsyncFrame) -> i64
    {
        self.stop.async_tasks.frames.insert((task_id, index), frame);
        self.frame_id(FrameRef::Async { task_id, index })
    }

    /// The stored [`AsyncFrame`] for `(task_id, index)` in the current stop.
    ///
    /// # Errors
    ///
    /// A `stale_handle` message when the frame is not in the current stop.
    pub fn async_frame(&self, task_id: u64, index: usize) -> Result<&AsyncFrame, String>
    {
        self.stop
            .async_tasks
            .frames
            .get(&(task_id, index))
            .ok_or_else(|| format!("stale_handle: async frame ({task_id}, {index}) is not from the current stop"))
    }

    fn allocate(&mut self) -> i64
    {
        let id = self.next;
        self.next += 1;
        id
    }

    /// A new frame id for `frame`.
    pub fn frame_id(&mut self, frame: FrameRef) -> i64
    {
        let id = self.allocate();
        self.stop.frames.insert(id, frame);
        id
    }

    /// A new `variablesReference` for `reference`.
    pub fn reference(&mut self, reference: Reference) -> i64
    {
        let id = self.allocate();
        self.stop.references.insert(id, reference);
        id
    }

    /// The frame `id` names in the current stop.
    ///
    /// # Errors
    ///
    /// A `stale_handle` message for an id that is not from the current stop.
    pub fn frame(&self, id: i64) -> Result<FrameRef, String>
    {
        self.stop
            .frames
            .get(&id)
            .copied()
            .ok_or_else(|| format!("stale_handle: frame id {id} is not from the current stop"))
    }

    /// What `variablesReference` `id` names in the current stop.
    ///
    /// # Errors
    ///
    /// An `invalid reference` message for `0`, which names no variables (a leaf's
    /// reference), and a `stale_handle` message for an id that is not from the current
    /// stop.
    pub fn resolve(&self, id: i64) -> Result<Reference, String>
    {
        if id == 0 {
            return Err("invalid reference: variablesReference 0 names no variables".to_owned());
        }
        self.stop
            .references
            .get(&id)
            .copied()
            .ok_or_else(|| format!("stale_handle: variablesReference {id} is not from the current stop"))
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn invalidated_ids_are_stale_and_never_reused()
    {
        let mut handles = Handles::default();
        let frame = FrameRef::Os {
            thread: ThreadId::new(1),
            index: 0,
        };
        let id = handles.frame_id(frame);
        let statics = handles.reference(Reference::Statics);
        assert_eq!(handles.frame(id), Ok(frame));
        assert_eq!(handles.resolve(statics), Ok(Reference::Statics));
        handles.invalidate();
        assert!(handles.frame(id).unwrap_err().starts_with("stale_handle"));
        assert!(handles.resolve(statics).unwrap_err().starts_with("stale_handle"));
        let again = handles.frame_id(frame);
        assert!(again > statics, "ids are not reused");
        assert!(handles.resolve(again).is_err(), "a frame id is not a variablesReference");
    }

    #[test]
    fn a_new_stop_generation_forgets_ids_and_the_same_one_keeps_them()
    {
        let mut handles = Handles::default();
        handles.enter_stop(3);
        let statics = handles.reference(Reference::Statics);
        handles.enter_stop(3);
        assert_eq!(handles.resolve(statics), Ok(Reference::Statics), "same stop");
        handles.enter_stop(4);
        assert!(handles.resolve(statics).unwrap_err().starts_with("stale_handle"));
    }

    #[test]
    fn ids_are_filed_under_the_stop_their_read_was_served_in()
    {
        let mut handles = Handles::default();
        handles.enter_stop(3);
        let old = handles.reference(Reference::Statics);
        // A request with no ids to check sampled stop 3, but its read was served in 4.
        assert_eq!(handles.served_in(None, 4), Ok(()));
        let new = handles.reference(Reference::Statics);
        assert_eq!(handles.generation(), Some(4));
        assert!(handles.resolve(old).unwrap_err().starts_with("stale_handle"));
        // A later request entering stop 4 keeps the ids of that read.
        handles.enter_stop(4);
        assert_eq!(handles.resolve(new), Ok(Reference::Statics));
        // Ids looked up in stop 4 are not mixed with a read served in stop 5.
        let error = handles.served_in(Some(4), 5).unwrap_err();
        assert!(error.starts_with("stale_handle"), "{error}");
        assert!(handles.resolve(new).unwrap_err().starts_with("stale_handle"));
    }

    #[test]
    fn reference_zero_is_invalid_not_stale()
    {
        let error = Handles::default().resolve(0).unwrap_err();
        assert!(error.starts_with("invalid reference"), "{error}");
    }

    #[test]
    fn async_thread_ids_are_disjoint_stable_within_stop_and_invalidated_on_resume()
    {
        let mut handles = Handles::default();
        handles.enter_stop(1);
        let os_ids = HashSet::from([1, 7, ASYNC_THREAD_ID_BASE]);
        let task_a = handles.async_thread_id(42, &os_ids);
        assert_ne!(task_a, ASYNC_THREAD_ID_BASE, "skips colliding OS thread id");
        assert!(task_a > ASYNC_THREAD_ID_BASE);
        // Repeated lookup in the same stop returns the same DAP id.
        assert_eq!(handles.async_thread_id(42, &os_ids), task_a);
        let task_b = handles.async_thread_id(99, &os_ids);
        assert_ne!(task_a, task_b);
        assert_eq!(handles.thread(task_a), Ok(ThreadRef::AsyncTask(42)));
        assert_eq!(handles.thread(task_b), Ok(ThreadRef::AsyncTask(99)));
        assert_eq!(handles.thread(7), Ok(ThreadRef::Os(ThreadId::new(7))));
        assert_eq!(
            handles.thread(ASYNC_THREAD_ID_BASE),
            Ok(ThreadRef::Os(core_thread(ASYNC_THREAD_ID_BASE)))
        );

        // Resume invalidates async task thread ids and never reuses them.
        handles.invalidate();
        assert!(handles.thread(task_a).unwrap_err().starts_with("stale_handle"));
        assert!(handles.thread(task_b).unwrap_err().starts_with("stale_handle"));
        handles.enter_stop(2);
        let task_a_next = handles.async_thread_id(42, &HashSet::from([1, 7]));
        assert!(task_a_next > task_b, "ids are not reused across stops");
        assert_eq!(handles.thread(task_a_next), Ok(ThreadRef::AsyncTask(42)));
        assert!(handles.thread(task_a).unwrap_err().starts_with("stale_handle"));
    }
}
