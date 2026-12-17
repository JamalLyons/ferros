//! Logical async call chains: the coroutines a future awaits, read from its value rather
//! than from a thread's stack.
//!
//! A suspended `async fn` or `async` block is a coroutine whose state (`Suspend0`,
//! `Suspend1`, ...) holds the future it awaits as `__awaitee`. When that future is itself a
//! coroutine (directly, or behind a `Pin<Box<_>>`, a `Box<dyn Future>`, a reference, or a
//! `ManuallyDrop`, `UnsafeCell`, `Cell` or `RefCell` holding it inline) it is suspended
//! too, and so on down to a leaf future that is not a coroutine.
//! [`Session::async_frames`] walks that chain and reports one [`AsyncFrame`] per
//! coroutine, innermost first, as a backtrace lists frames.
//!
//! Each frame's `.await` location comes from DWARF: rustc gives the member of each
//! `SuspendN` variant the `DW_AT_decl_file` and `DW_AT_decl_line` of the `.await` (or
//! `yield`) it stands for. rustc emits no `DW_AT_decl_column` on these members, so two
//! `.await`s on one line share a location.
//!
//! ## Metadata and variables
//!
//! An [`AsyncFrame`] is metadata only: function, typed [`CoroutineState`], `.await`
//! location and the coroutine's address. Its locals, upvars and awaited future are read on
//! demand by [`Session::async_frame_variables`], with the [`FormatOptions`] given there, so
//! a caller can keep a stop's frames and format their variables any number of ways (or not
//! at all). A frame's variables can be read only in the stop it was made in, as a
//! [`ValueHandle`](crate::values::ValueHandle) can be expanded.
//!
//! Heap futures (a runtime's parked tasks) have no [`Variable`]: the crate-internal
//! `Session::async_frames_at` walks from any typed place, such as an address and the
//! coroutine type.
//!
//! ## Moved `async fn` arguments
//!
//! rustc lowers `async fn f(x: T)` to a coroutine that captures `x` as an upvar and whose
//! body begins `let x = x;`. While no `.await` follows the argument's last use, the upvar
//! is the stored one and is reported in [`AsyncFrameVariables::upvars`]. When the argument
//! is used after an `.await`, the moved local is the stored one: rustc lists the upvar at
//! the local's offset, and the frame reports it once, in
//! [`AsyncFrameVariables::locals`]. DWARF does not tell that implicit move from a
//! user-written `let x = x + 1;` that shadows the argument, so the engine does not guess.
//!
//! Decision (#1098): front ends present an async frame's upvars and locals together, as one
//! list of the frame's variables (upvars first, then locals, each in DWARF order), and do
//! not label upvars "arguments" or imply that a local is not one. The split stays in the
//! API for callers that want it, and an argument is never listed twice.

use std::cell::OnceCell;
use std::sync::Arc;

use super::Session;
use super::variables::variable_storage;
use crate::error::{DebuggerError, Result};
use crate::symbols::{BinaryImage, ImageId};
use crate::types::{Address, SourceLocation};
use crate::values::FormatOptions;
use crate::values::path::Place;
use crate::values::pretty::{CoroutineFrame, CoroutineState, FieldRole, coroutine_chain, coroutine_frame};
use crate::values::scope::Variable;
use crate::values::tree::{self, ValueNode};

/// One coroutine of a logical async call chain: its metadata. Its variables are read
/// with [`Session::async_frame_variables`] in the stop the frame was made in.
///
/// Equality also compares the stop a frame was read in, so the same coroutine read in two
/// stops is unequal; identify a frame across stops by [`Self::address`] instead.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AsyncFrame
{
    /// The function the coroutine runs: the `async fn` (`app::fetch`), or for an `async`
    /// block or closure the enclosing function and the coroutine's segment
    /// (`app::main::{async_block#0}`).
    pub function: String,
    /// The coroutine's type name (`app::fetch::{async_fn_env#0}`).
    pub coroutine_type: String,
    /// The coroutine's state. [`CoroutineState::suspend_index`] is which `.await` a
    /// suspended coroutine waits at.
    pub state: CoroutineState,
    /// The file and line of the `.await` a suspended coroutine waits at, from DWARF;
    /// `None` in any other state or when DWARF records none. Has no column.
    pub await_location: Option<SourceLocation>,
    /// Where the coroutine is in target memory: stable while the future stays put (a
    /// pinned future does), so it identifies the frame across stops. `None` when the
    /// coroutine is held in registers.
    pub address: Option<Address>,
    /// What [`Session::async_frame_variables`] reads.
    source: FrameSource,
}

/// Where an [`AsyncFrame`]'s variables are, and the stop that is true in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FrameSource
{
    image: ImageId,
    place: Place,
    /// The value handle generation of the stop the frame was made in.
    generation: u64,
}

impl AsyncFrame
{
    /// Which suspension point a suspended coroutine waits at (`n` of `Suspendn`), counted
    /// from zero in source order; `None` in any other state.
    #[must_use]
    pub const fn suspend_index(&self) -> Option<u32>
    {
        self.state.suspend_index()
    }
}

/// The live variables of one [`AsyncFrame`], as value nodes whose handles expand until the
/// target resumes. See the module docs on how an `async fn`'s moved arguments are listed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct AsyncFrameVariables
{
    /// Locals live across the suspension point, in DWARF order.
    pub locals: Vec<ValueNode>,
    /// Captured upvars (the arguments of an `async fn`, the captures of an `async`
    /// block), in DWARF order. An upvar the body moved into a local of its own (an
    /// argument used after an `.await`, rebound or shadowed by a `let`) is no longer
    /// stored and is not listed; the local is.
    pub upvars: Vec<ValueNode>,
    /// The future the coroutine awaits (`__awaitee`). For every frame but the innermost,
    /// it holds the next inner frame's coroutine.
    pub awaitee: Option<ValueNode>,
}

impl Session
{
    /// The logical async call chain of `future`, a variable from the current stop holding
    /// a coroutine (an `async fn`'s or `async` block's future, directly or behind
    /// pointers such as `Pin<Box<_>>` or `Pin<Box<dyn Future>>`, and inside `ManuallyDrop`,
    /// `UnsafeCell`, `Cell` or `RefCell`, nested in any order): one frame per coroutine
    /// it awaits, innermost first, ending with `future`'s own coroutine. A coroutine that
    /// is not suspended ends the chain. Frames carry metadata only; read a frame's
    /// variables with [`Self::async_frame_variables`].
    ///
    /// Empty when `future` holds no coroutine or its type is unknown.
    ///
    /// # Errors
    ///
    /// A state error unless stopped.
    pub fn async_frames(&mut self, future: &Variable) -> Result<Vec<AsyncFrame>>
    {
        self.require_stopped()?;
        let Some((image, ty)) = self.variable_type(future) else {
            return Ok(Vec::new());
        };
        let Ok(storage) = variable_storage(future) else {
            return Ok(Vec::new());
        };
        self.async_frames_at(&image, Place { ty, storage })
    }

    /// The logical async call chain of the future at `root`, a place typed in `image`:
    /// as [`Self::async_frames`], for a future that is no variable, such as a task's
    /// future on the heap (`Place { ty, storage: Storage::Memory(address) }`).
    ///
    /// # Errors
    ///
    /// A state error unless stopped.
    pub(crate) fn async_frames_at(&mut self, image: &Arc<BinaryImage>, root: Place) -> Result<Vec<AsyncFrame>>
    {
        self.require_stopped()?;
        let generation = self.value_handles.current(self.stop_generation);
        let id = image.id();
        let chain = self
            .with_formatter(image, FormatOptions::default(), &OnceCell::new(), |formatter| {
                coroutine_chain(root, formatter)
            })
            .unwrap_or_default();
        let mut frames: Vec<AsyncFrame> = chain
            .into_iter()
            .map(|frame| {
                let CoroutineFrame {
                    type_name,
                    function,
                    place,
                    state,
                    address,
                    source,
                    fields: _,
                } = frame;
                AsyncFrame {
                    function,
                    coroutine_type: type_name,
                    state,
                    await_location: state.suspend_index().and(source),
                    address,
                    source: FrameSource {
                        image: id,
                        place,
                        generation,
                    },
                }
            })
            .collect();
        frames.reverse();
        Ok(frames)
    }

    /// The live locals, upvars and awaited future of `frame`, from [`Self::async_frames`]
    /// in the current stop, as value nodes in `options`.
    ///
    /// # Errors
    ///
    /// A state error unless stopped, and [`DebuggerError::StaleHandle`] when `frame` is
    /// from an earlier stop or target memory or registers were written since.
    pub fn async_frame_variables(&mut self, frame: &AsyncFrame, options: FormatOptions) -> Result<AsyncFrameVariables>
    {
        self.require_stopped()?;
        let FrameSource {
            image,
            place,
            generation,
        } = &frame.source;
        if !self.value_handles.is_current(*generation, self.stop_generation) {
            return Err(DebuggerError::StaleHandle);
        }
        let image = self.symbols.image_by_id(*image).ok_or(DebuggerError::StaleHandle)?;
        let described = self
            .with_formatter(&image, options, &OnceCell::new(), |formatter| {
                coroutine_frame(place, formatter).map(|read| {
                    read.fields
                        .into_iter()
                        .map(|(child, role)| (tree::describe(child.name, child.place, formatter), role))
                        .collect::<Vec<_>>()
                })
            })
            .flatten()
            .unwrap_or_default();
        let mut variables = AsyncFrameVariables::default();
        for (described, role) in described {
            let node = self.node(&image, options, described);
            match role {
                FieldRole::Local => variables.locals.push(node),
                FieldRole::Upvar => variables.upvars.push(node),
                FieldRole::Awaitee => variables.awaitee = Some(node),
            }
        }
        Ok(variables)
    }
}
