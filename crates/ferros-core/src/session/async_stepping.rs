//! Await-aware continuation traps for source-line stepping (`next`, `step`, and `finish`)
//! across `.await` suspension points (issue #1080).
//!
//! When a source step starts inside a Rust coroutine (`async fn`, `async` block, or `async`
//! closure), [`Session::detect_async_step`] records its poll function and its pinned
//! coroutine pointer (`Pin<&mut Coroutine>`), read from the frame's first formal parameter
//! in DWARF. That pointer identifies the task's future instance across polls and across
//! OS worker threads (work-stealing).
//!
//! When the coroutine returns `Poll::Pending`, its state in target memory is
//! [`CoroutineState::Suspend`]. Instead of stopping in the awaiting caller or executor poll
//! loop, the line step plants a private continuation trap at the coroutine poll function's
//! `after_prologue` address and resumes execution. Any thread hitting that trap is checked
//! against the recorded coroutine pointer:
//! - A different coroutine instance (another concurrent task polling the same `async fn`)
//!   is stepped over the trap and continues unreported.
//! - The matching coroutine instance (on the same or another OS worker thread) releases the
//!   continuation trap, switches the step plan to that thread, and continues stepping past
//!   the coroutine's state-machine dispatch switch back into the `.await` line (or, for
//!   `finish`, re-arms the return trap for the new caller frame).

use std::cell::OnceCell;

use super::exits::SiteOwner;
use super::{Session, SourcePosition};
use crate::breakpoints::BreakpointId;
use crate::error::Result;
use crate::symbols::ImageId;
use crate::types::{Address, ThreadId};
use crate::values::location::{Unavailable, ValueLocation, VariableValue};
use crate::values::path::{Place, Storage};
use crate::values::pretty::{CoroutineState, coroutine_frame, coroutine_place};
use crate::values::scope::first_formal_parameter;
use crate::values::types::{DieOffset, TypeId};
use crate::values::{FormatOptions, tree};

/// One armed continuation trap on a suspended coroutine's poll re-entry.
struct Trap
{
    address: Address,
    id: BreakpointId,
    owner: SiteOwner,
}

/// The coroutine a source step started in: its poll function and its pinned instance in
/// target memory, which stays fixed across polls and across worker threads.
struct CoroutineContext
{
    image: ImageId,
    /// Entry of the coroutine's poll/resume function (`FunctionAddress::entry`).
    entry: Address,
    /// Post-prologue address of the coroutine's poll/resume function, where the
    /// continuation trap is planted when the coroutine suspends.
    after_prologue: Address,
    /// Source position at `after_prologue` (the coroutine's state-machine dispatch
    /// switch), skipped on re-entry so the step does not stop on the `async fn` brace.
    dispatch_position: SourcePosition,
    /// Address of this coroutine instance in target memory (`Pin<&mut Coroutine>`).
    coroutine_ptr: Address,
    /// The coroutine enum type in `image`.
    coroutine_type: TypeId,
}

/// Await-aware continuation state of one `LinePlan`.
#[derive(Default)]
pub(super) struct AsyncStep
{
    /// Present when the step started inside a coroutine (`async fn`, `async` block, or
    /// `async` closure).
    context: Option<CoroutineContext>,
    /// The armed continuation trap while the coroutine is suspended at `.await`.
    trap: Option<Trap>,
    /// True after the matching coroutine re-entered `after_prologue` and is stepping
    /// through its state-machine dispatch switch back into the `.await` line.
    resuming_await: bool,
    /// A restore failed; the remaining trap is retried on the next cleanup.
    cleanup_pending: bool,
}

impl AsyncStep
{
    /// Whether `id` is this step's private continuation trap whose restore failed.
    pub(super) fn cleanup_pending_at(&self, id: BreakpointId) -> bool
    {
        self.cleanup_pending
            && self
                .trap
                .as_ref()
                .is_some_and(|trap| trap.id == id && !matches!(trap.owner, SiteOwner::User))
    }

    pub(super) fn claim_site(&mut self, id: BreakpointId)
    {
        if let Some(trap) = &mut self.trap
            && trap.id == id
        {
            trap.owner = SiteOwner::User;
        }
    }

    /// Whether `address` is this step's private continuation trap (not a user breakpoint's
    /// site).
    pub(super) fn private_trap_at(&self, address: Address) -> bool
    {
        !self.cleanup_pending
            && self
                .trap
                .as_ref()
                .is_some_and(|trap| trap.address == address && !matches!(trap.owner, SiteOwner::User))
    }

    /// Whether the step is currently suspended waiting for the coroutine to be re-polled.
    pub(super) fn is_waiting(&self) -> bool
    {
        !self.cleanup_pending && self.trap.is_some()
    }

    /// Whether `address` is the armed continuation trap, and whether a user breakpoint owns
    /// its site.
    pub(super) fn armed_at(&self, address: Address) -> Option<bool>
    {
        if self.cleanup_pending {
            return None;
        }
        self.trap
            .as_ref()
            .filter(|trap| trap.address == address)
            .map(|trap| matches!(trap.owner, SiteOwner::User))
    }

    /// Whether the step just resumed at the coroutine's `after_prologue` and is stepping
    /// through the state-machine dispatch switch back to the `.await` line.
    pub(super) fn is_resuming_await(&self) -> bool
    {
        self.resuming_await
    }

    pub(super) fn set_resuming_await(&mut self)
    {
        self.resuming_await = true;
    }

    pub(super) fn clear_resuming_await(&mut self)
    {
        self.resuming_await = false;
    }

    /// Whether `position` belongs to the coroutine's re-entry dispatch header rather than
    /// the `.await` body or a later statement.
    pub(super) fn is_dispatch_position(&self, position: &SourcePosition) -> bool
    {
        position.line.is_none() || self.context.as_ref().is_some_and(|ctx| *position == ctx.dispatch_position)
    }
}

impl Session
{
    /// Inspect logical frame `frame` of `thread` when a source step starts: if it is inside
    /// a Rust coroutine (`async fn`, `async` block, or `async` closure), record its poll
    /// function and pinned coroutine pointer so the step can follow it across `.await`
    /// suspensions. `pc` is where the frame's code is looked up: the thread's pc, or a
    /// caller's call instruction.
    pub(super) fn detect_async_step(&mut self, thread: ThreadId, frame: usize, pc: Address) -> AsyncStep
    {
        let Some(function) = self
            .symbols
            .image_for_address(pc)
            .and_then(|image| image.function_containing(pc).ok().flatten())
        else {
            return AsyncStep::default();
        };
        let Some((image, coroutine_ptr, coroutine_type)) = self.coroutine_at_frame(thread, frame, pc) else {
            return AsyncStep::default();
        };
        let dispatch_position = self.position_at(function.after_prologue, None);
        tracing::debug!(
            function = %function.name,
            %coroutine_ptr,
            after_prologue = %function.after_prologue,
            "detected async coroutine for source step"
        );
        AsyncStep {
            context: Some(CoroutineContext {
                image,
                entry: function.entry,
                after_prologue: function.after_prologue,
                dispatch_position,
                coroutine_ptr,
                coroutine_type,
            }),
            trap: None,
            resuming_await: false,
            cleanup_pending: false,
        }
    }

    /// Whether the coroutine recorded in `async_step` has just suspended at an `.await`
    /// (`Poll::Pending`). When `require_left_function` is true (`next` / `step`), `pc` must
    /// also lie outside the coroutine's poll function.
    pub(super) fn coroutine_suspended(&mut self, async_step: &AsyncStep, pc: Address, require_left_function: bool) -> bool
    {
        let Some(ctx) = &async_step.context else {
            return false;
        };
        if require_left_function {
            let current_entry = self
                .symbols
                .image_for_address(pc)
                .and_then(|image| image.function_containing(pc).ok().flatten())
                .map(|function| function.entry);
            if current_entry == Some(ctx.entry) {
                return false;
            }
        }
        let Some(image) = self.symbols.image_by_id(ctx.image) else {
            return false;
        };
        let place = Place {
            ty: ctx.coroutine_type,
            storage: Storage::Memory(ctx.coroutine_ptr),
        };
        let state = self
            .with_formatter(&image, FormatOptions::default(), &OnceCell::new(), |formatter| {
                coroutine_frame(&place, formatter).map(|frame| frame.state)
            })
            .flatten();
        let suspended = matches!(state, Some(CoroutineState::Suspend(_)));
        if suspended {
            tracing::debug!(
                coroutine_ptr = %ctx.coroutine_ptr,
                state = ?state,
                "coroutine suspended at .await"
            );
        }
        suspended
    }

    /// Whether `thread` stopped at `pc` (the continuation trap's `after_prologue`) is
    /// polling the same coroutine instance that `async_step` is following.
    pub(super) fn matches_async_continuation(&mut self, async_step: &AsyncStep, thread: ThreadId, pc: Address) -> bool
    {
        let Some(ctx) = &async_step.context else {
            return false;
        };
        let Some((image, coroutine_ptr, _)) = self.coroutine_at_frame(thread, 0, pc) else {
            return false;
        };
        image == ctx.image && coroutine_ptr == ctx.coroutine_ptr
    }

    /// Arm the continuation trap at the coroutine's `after_prologue`, returning `true` when
    /// a trap is armed.
    pub(super) fn arm_async_trap(&mut self, async_step: &mut AsyncStep) -> Result<bool>
    {
        if async_step.cleanup_pending || async_step.trap.is_some() {
            return Ok(false);
        }
        let Some(ctx) = &async_step.context else {
            return Ok(false);
        };
        let address = ctx.after_prologue;
        let (id, owner) = self.take_site(address)?;
        async_step.trap = Some(Trap { address, id, owner });
        Ok(true)
    }

    /// Restore the continuation trap, keeping it for retry if restoring fails.
    pub(super) fn release_async_trap(&mut self, async_step: &mut AsyncStep) -> Result<()>
    {
        let Some(trap) = &async_step.trap else {
            async_step.cleanup_pending = false;
            return Ok(());
        };
        match self.release_site(trap.id, &trap.owner) {
            Ok(()) => {
                async_step.trap = None;
                async_step.cleanup_pending = false;
                Ok(())
            }
            Err(error) => {
                async_step.cleanup_pending = true;
                Err(error)
            }
        }
    }

    /// Read the coroutine instance (`(image, address, type)`) from the first formal
    /// parameter of the physical frame that holds logical frame `frame` of `thread`, whose
    /// code is at `pc`.
    fn coroutine_at_frame(&mut self, thread: ThreadId, frame: usize, pc: Address) -> Option<(ImageId, Address, TypeId)>
    {
        let image = self.symbols.image_for_address(pc)?;
        if !image.has_debug_info() {
            return None;
        }
        let file_pc = image.file_address(pc)?;
        let trace = self.stack_trace_with_registers_for(thread, frame + 1).ok()?;
        let regs = trace.frame_registers(frame)?;
        let frames = image.dwarf_frames(file_pc).ok()??;
        let (type_offset, value) = first_formal_parameter(
            frames,
            file_pc,
            regs,
            |address, len| self.read_memory(address, len),
            |address| image.runtime_address(address),
        )
        .ok()??;
        let types = image.types().ok()?;
        let ty = types.type_at(DieOffset(type_offset.0 as u64))?;
        let storage = value_storage(&value)?;
        let place = self
            .with_formatter(&image, FormatOptions::default(), &OnceCell::new(), |formatter| {
                coroutine_place(Place { ty, storage }, formatter)
            })
            .flatten()?;
        let address = tree::address(&place)?;
        (address != Address::ZERO).then_some((image.id(), address, place.ty))
    }
}

fn value_storage(value: &VariableValue) -> Option<Storage>
{
    let address = match value.location {
        Some(ValueLocation::Memory(address)) => Some(address),
        _ => None,
    };
    match (&value.bytes, address) {
        (Ok(bytes), _) => Some(Storage::Bytes(bytes.clone(), address)),
        (Err(Unavailable::TooLarge), Some(address)) => Some(Storage::Memory(address)),
        (Err(_), _) => None,
    }
}
