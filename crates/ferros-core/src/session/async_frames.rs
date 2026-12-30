//! Logical async call chains: the coroutines a future awaits, read from its value rather
//! than from a thread's stack.
//!
//! A suspended `async fn` or `async` block is a coroutine whose state (`Suspend0`,
//! `Suspend1`, ...) holds the future it awaits as `__awaitee`. When that future is itself a
//! coroutine (directly, or behind a `Pin<Box<_>>`, a `Box<dyn Future>`, a reference, or a
//! `ManuallyDrop`, `UnsafeCell`, `Cell` or `RefCell` holding it inline) it is suspended
//! too, and so on down to a leaf future that is not a coroutine.
//! [`Session::async_frames`] walks that chain and reports one [`AsyncFrame`] per
//! coroutine, innermost first, as a backtrace lists frames. A `dyn Future` whose coroutine
//! another loaded image (a library) defines continues the chain in that image's types,
//! read from its vtable; the frame reads its variables with those types.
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
//! A suspended `async fn` no longer owns an upvar it moved out (into an awaited call, or
//! into a local the coroutine does not save): such an upvar is not listed, unless its
//! bytes still read as the value it held (a value with no pointer inside, such as an
//! integer argument), which stays listed with that value. rustc records no move, so the
//! engine cannot tell a moved-out `Copy` argument from one still in use.
//!
//! ## A running `async fn` body
//!
//! A stopped resume function lists each upvar twice: the capture, read from the coroutine,
//! and the local the body moved it into, which shadows it. [`Session::frame_variables`]
//! reports one entry per argument: the local when it holds the live value (rustc saved it
//! in the coroutine, or this is the first poll, before any `.await`, so the local's stack
//! slot is current), and otherwise the upvar, if its bytes survive the move as above.
//! After a poll resumes from an `.await`, a local on the stack was written by an earlier
//! poll and holds nothing current.
//!
//! Decision (#1098): front ends present an async frame's upvars and locals together, as one
//! list of the frame's variables (upvars first, then locals, each in DWARF order), and do
//! not label upvars "arguments" or imply that a local is not one. The split stays in the
//! API for callers that want it, and an argument is never listed twice.

use std::cell::OnceCell;
use std::sync::Arc;

use super::Session;
use super::variables::{memory_address, variable_storage};
use crate::error::{DebuggerError, Result};
use crate::symbols::{BinaryImage, ImageId};
use crate::types::{Address, SourceLocation};
use crate::values::FormatOptions;
use crate::values::path::{Place, Storage};
use crate::values::pretty::{
    CoroutineFrame, CoroutineState, FieldRole, coroutine_chain, coroutine_frame, resume_layout, survives_move,
};
use crate::values::scope::Variable;
use crate::values::tree::{self, ValueNode};
use crate::values::types::{DieOffset, TypeId};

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
    /// A thread is polling this coroutine now: it is the innermost frame of a task that
    /// is [`AsyncTaskState::Running`](crate::AsyncTaskState::Running). Such a frame
    /// on its first poll still reads [`CoroutineState::Unresumed`] until it first
    /// suspends, so front ends label it running instead. Always `false` for
    /// [`Session::async_frames`], which does not know whether a variable's future is
    /// being polled.
    pub polling: bool,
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
                    image,
                    fields: _,
                } = frame;
                AsyncFrame {
                    function,
                    coroutine_type: type_name,
                    state,
                    await_location: state.suspend_index().and(source),
                    address,
                    polling: false,
                    source: FrameSource {
                        image: image.map_or(id, |image| image.id()),
                        place,
                        generation,
                    },
                }
            })
            .collect();
        frames.reverse();
        Ok(frames)
    }

    /// `variables`, read from a frame running `function` (its debug info entry and name), with each
    /// upvar of the coroutine whose resume function that is and the local the body moved it
    /// into reported once (see the module docs). Unchanged when `function` is no coroutine's
    /// resume function or the coroutine cannot be found in memory.
    pub(super) fn live_resume_variables(
        &mut self,
        image: &Arc<BinaryImage>,
        function: (DieOffset, &str),
        mut variables: Vec<Variable>,
    ) -> Vec<Variable>
    {
        let Ok(types) = image.types() else {
            return variables;
        };
        let Some(layout) = resume_layout(function.0, function.1, types) else {
            return variables;
        };

        // Types compare by name: each compilation unit describes its own copy.
        let type_name = |ty: TypeId| types.get(types.strip_aliases(ty)).and_then(|ty| ty.name.clone());
        let type_of = |variable: &Variable| {
            variable
                .type_offset
                .and_then(|offset| types.type_at(DieOffset(offset.0 as u64)))
                .and_then(type_name)
        };
        // Each upvar's entry is the variable of its name and type at its offset in the
        // coroutine, and every upvar found must agree on where the coroutine is.
        let mut coroutine: Option<Address> = None;
        let mut upvars = Vec::new();
        for &(ref name, ty, offset) in &layout.upvars {
            let Some(ty_name) = type_name(ty) else {
                continue;
            };
            let same = |variable: &Variable| variable.name == *name && type_of(variable).as_ref() == Some(&ty_name);
            let found = variables.iter().enumerate().find_map(|(index, variable)| {
                let start = memory_address(variable)?.checked_sub(offset)?;
                same(variable).then_some((index, start))
            });
            let Some((index, start)) = found else {
                continue;
            };
            if coroutine.is_some_and(|known| known != start) {
                return variables;
            }
            coroutine = Some(start);
            let local = variables
                .iter()
                .enumerate()
                .skip(index + 1)
                .find(|(_, variable)| same(variable))
                .map(|(local, _)| local);
            upvars.push((index, local, ty));
        }
        let Some(coroutine) = coroutine else {
            return variables;
        };
        let place = Place {
            ty: layout.ty,
            storage: Storage::Memory(coroutine),
        };
        let state = self
            .with_formatter(image, FormatOptions::default(), &OnceCell::new(), |formatter| {
                coroutine_frame(&place, formatter).map(|frame| frame.state)
            })
            .flatten();
        let Some(state) = state else {
            return variables;
        };
        let first_poll = state == CoroutineState::Unresumed;
        let saved = |variable: &Variable| {
            memory_address(variable).is_some_and(|address| {
                address >= coroutine
                    && layout
                        .size
                        .and_then(|size| coroutine.checked_add(size))
                        .is_none_or(|end| address < end)
            })
        };
        let mut hidden = vec![false; variables.len()];
        for (upvar, local, ty) in upvars {
            let moved = match local {
                Some(local) if first_poll || saved(&variables[local]) => {
                    hidden[upvar] = true;
                    continue;
                }
                Some(local) => {
                    hidden[local] = true;
                    true
                }
                None => layout.moves_upvars && !first_poll,
            };
            if moved && !survives_move(ty, types) {
                hidden[upvar] = true;
            }
        }
        let mut hidden = hidden.into_iter();
        variables.retain(|_| !hidden.next().unwrap_or(false));
        variables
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
