//! Stop-scoped handles: the DAP `frameId`s and `variablesReference`s of the current stop.
//!
//! Every id is a positive `i64` from one counter that is never reset, so an id handed out
//! before a resume is never reused for something else. [`Handles::invalidate`] forgets
//! every id; the server calls it on each resume, stop and exit, so an id from an earlier
//! stop is answered with a `stale_handle` error, never with the current stop's data.
//! The engine's value handles end at the next stop too, so a `Node` reference that
//! somehow outlived its stop would still fail in the engine.

use std::collections::HashMap;

use ferros_core::ThreadId;
use ferros_core::values::tree::{ChildKind, ValueHandle};

/// What a frame id names: a frame of a thread, as `Session::stack_trace_for` numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FrameRef
{
    /// The frame's thread.
    pub thread: ThreadId,
    /// Its index, innermost first, inline frames included.
    pub index: usize,
}

/// What a `variablesReference` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reference
{
    /// The arguments and locals of a frame.
    Locals(FrameRef),
    /// The main executable's statics.
    Statics,
    /// The registers of a frame.
    Registers(FrameRef),
    /// The children of a value-tree node.
    Node
    {
        /// The engine's handle of the children.
        handle: ValueHandle,
        /// What the children are.
        kind: ChildKind,
    },
}

/// The handles of the current stop.
#[derive(Debug)]
pub(super) struct Handles
{
    /// The next id handed out.
    next: i64,
    frames: HashMap<i64, FrameRef>,
    references: HashMap<i64, Reference>,
}

impl Default for Handles
{
    fn default() -> Self
    {
        Self {
            next: 1,
            frames: HashMap::new(),
            references: HashMap::new(),
        }
    }
}

impl Handles
{
    /// Forget every handle: the program resumed, stopped again or ended.
    pub fn invalidate(&mut self)
    {
        self.frames.clear();
        self.references.clear();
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
        self.frames.insert(id, frame);
        id
    }

    /// A new `variablesReference` for `reference`.
    pub fn reference(&mut self, reference: Reference) -> i64
    {
        let id = self.allocate();
        self.references.insert(id, reference);
        id
    }

    /// The frame `id` names in the current stop.
    ///
    /// # Errors
    ///
    /// A `stale_handle` message for an id that is not from the current stop.
    pub fn frame(&self, id: i64) -> Result<FrameRef, String>
    {
        self.frames
            .get(&id)
            .copied()
            .ok_or_else(|| format!("stale_handle: frame id {id} is not from the current stop"))
    }

    /// What `variablesReference` `id` names in the current stop.
    ///
    /// # Errors
    ///
    /// A `stale_handle` message for an id that is not from the current stop.
    pub fn resolve(&self, id: i64) -> Result<Reference, String>
    {
        self.references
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
        let frame = FrameRef {
            thread: ThreadId(1),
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
}
