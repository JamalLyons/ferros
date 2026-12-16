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

use std::cell::OnceCell;

use super::Session;
use super::variables::variable_storage;
use crate::error::Result;
use crate::types::SourceLocation;
use crate::values::FormatOptions;
use crate::values::path::Place;
use crate::values::pretty::{CoroutineFrame, FieldRole, coroutine_chain};
use crate::values::scope::Variable;
use crate::values::tree::{self, ValueNode};

/// One coroutine of a logical async call chain.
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
    /// The coroutine's state: `Unresumed`, `Suspend0`, `Suspend1`, ..., `Returned` or
    /// `Panicked`.
    pub state: String,
    /// Which suspension point a suspended coroutine waits at (`n` of `Suspendn`), counted
    /// from zero in source order; `None` in any other state.
    pub suspend_index: Option<u32>,
    /// The file and line of the `.await` a suspended coroutine waits at, from DWARF;
    /// `None` in any other state or when DWARF records none. Has no column.
    pub await_location: Option<SourceLocation>,
    /// Locals live across the suspension point, in DWARF order.
    pub locals: Vec<ValueNode>,
    /// Captured upvars (the arguments of an `async fn`, the captures of an `async`
    /// block), in DWARF order. An upvar the body moved into a local of its own (an
    /// argument rebound or shadowed by a `let`) is no longer stored and is not listed;
    /// the local is.
    pub upvars: Vec<ValueNode>,
    /// The future the coroutine awaits (`__awaitee`). For every frame but the innermost
    /// (the first), it holds the previous frame's coroutine: the one it awaits.
    pub awaitee: Option<ValueNode>,
}

impl Session
{
    /// The logical async call chain of `future`, a variable from the current stop holding
    /// a coroutine (an `async fn`'s or `async` block's future, directly or behind
    /// pointers such as `Pin<Box<_>>` or `Pin<Box<dyn Future>>`, and inside `ManuallyDrop`,
    /// `UnsafeCell`, `Cell` or `RefCell`, nested in any order): one frame per coroutine
    /// it awaits, innermost first, ending with `future`'s own coroutine. A coroutine that
    /// is not suspended ends the chain. Value nodes use `options`, and their handles
    /// expand until the target resumes, as [`Self::variable_node`]'s do.
    ///
    /// Empty when `future` holds no coroutine or its type is unknown.
    ///
    /// # Errors
    ///
    /// A state error unless stopped.
    pub fn async_frames(&mut self, future: &Variable, options: FormatOptions) -> Result<Vec<AsyncFrame>>
    {
        self.require_stopped()?;
        let Some((image, ty)) = self.variable_type(future) else {
            return Ok(Vec::new());
        };
        let Ok(storage) = variable_storage(future) else {
            return Ok(Vec::new());
        };
        let root = Place { ty, storage };
        let Some(described) = self.with_formatter(&image, options, &OnceCell::new(), |formatter| {
            coroutine_chain(root, formatter)
                .into_iter()
                .map(|frame| {
                    let CoroutineFrame {
                        type_name,
                        function,
                        state_name,
                        suspend_index,
                        source,
                        fields,
                    } = frame;
                    let fields: Vec<_> = fields
                        .into_iter()
                        .map(|(child, role)| (tree::describe(child.name, child.place, formatter), role))
                        .collect();
                    (
                        AsyncFrame {
                            function,
                            coroutine_type: type_name,
                            state: state_name,
                            suspend_index,
                            await_location: suspend_index.and(source),
                            locals: Vec::new(),
                            upvars: Vec::new(),
                            awaitee: None,
                        },
                        fields,
                    )
                })
                .collect::<Vec<_>>()
        }) else {
            return Ok(Vec::new());
        };
        let mut frames: Vec<AsyncFrame> = described
            .into_iter()
            .map(|(mut frame, fields)| {
                for (described, role) in fields {
                    let node = self.node(&image, options, described);
                    match role {
                        FieldRole::Local => frame.locals.push(node),
                        FieldRole::Upvar => frame.upvars.push(node),
                        FieldRole::Awaitee => frame.awaitee = Some(node),
                    }
                }
                frame
            })
            .collect();
        frames.reverse();
        Ok(frames)
    }
}
