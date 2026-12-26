//! `step_out`: which frame the step leaves (issue #1440), and when it has left an inlined
//! one (issue #935).
//!
//! A physical frame is left at its return address, in its caller's frame
//! ([`OutTarget`]). An inlined frame of an outer function is left in two parts: the thread
//! first returns to the function that holds it, then leaves it as an inlined frame at the
//! pc.
//!
//! An inlined frame has no return address of its own. The step runs over calls, as
//! `step_over` does, until the frame is no longer among the logical frames at the pc and
//! the pc has a source line in the caller. A frame is recognised by its function and its
//! callers' call sites ([`FrameKey`]).

use super::Session;
use crate::error::{DebuggerError, Result};
use crate::symbols::SymbolFrame;
use crate::types::{Address, SourceLocation, StackFrame, SymbolName, ThreadId};

/// Logical frames read past the frame a `step_out` leaves when looking for its caller. A
/// longer inline chain is read again with twice as many.
const CALLER_SEARCH: usize = 32;

/// One logical frame at a pc, as a `step_out` of an inlined frame recognises it: its
/// function and, for a frame with an inlined callee, the call site of that callee (its
/// location). The innermost frame's location moves with the pc and is not compared.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct FrameKey
{
    pub(super) function: String,
    call_site: Option<(String, Option<u32>)>,
}

impl FrameKey
{
    pub(super) fn of(frame: &SymbolFrame) -> Self
    {
        Self::new(&frame.symbol, frame.location.as_ref())
    }

    fn new(symbol: &SymbolName, location: Option<&SourceLocation>) -> Self
    {
        Self {
            function: symbol.display_name().to_owned(),
            call_site: location.map(|location| (location.file.clone(), location.line)),
        }
    }
}

/// Where a `step_out` runs to, to leave a frame that is not an inlined frame at the pc.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct OutTarget
{
    /// The return address to run to.
    pub(super) address: Address,
    /// The stack pointer there, which tells the frame from a deeper recursion.
    pub(super) sp: Address,
    /// When the frame to leave is inlined into the function at `address`: that frame and
    /// its callers, outermost first, still to be left from there.
    pub(super) inline_exit: Option<Vec<FrameKey>>,
}

/// Where to run to leave frame `index` of `frames` (innermost first), or `None` when the
/// frames do not show it.
fn out_target(frames: &[StackFrame], index: usize) -> Option<OutTarget>
{
    let physical = index + frames.get(index..)?.iter().position(|frame| !frame.is_inlined())?;
    // The physical frame just inside the function that holds frame `index`; none when that
    // function is the innermost one.
    let callee = frames[..index].iter().rfind(|frame| !frame.is_inlined());
    if frames[index].is_inlined()
        && let Some(callee) = callee
    {
        let exit = frames[index..=physical]
            .iter()
            .rev()
            .map(|frame| Some(FrameKey::new(frame.symbol.as_ref()?, frame.location.as_ref())))
            .collect::<Option<Vec<_>>>()?;
        return Some(OutTarget {
            address: callee.return_address?,
            sp: frames[physical].sp,
            inline_exit: Some(exit),
        });
    }
    let caller = frames[physical + 1..].iter().find(|frame| !frame.is_inlined())?;
    Some(OutTarget {
        address: frames[physical].return_address?,
        sp: caller.sp,
        inline_exit: None,
    })
}

/// Whether `outermost_first` (the logical frames at a pc) begins with `keys`: the same
/// functions, and the same call sites for every key but the last.
fn begins_with(outermost_first: &[&SymbolFrame], keys: &[FrameKey]) -> bool
{
    outermost_first.len() >= keys.len()
        && outermost_first.iter().zip(keys).enumerate().all(|(depth, (frame, key))| {
            let found = FrameKey::of(frame);
            found.function == key.function && (depth + 1 == keys.len() || found.call_site == key.call_site)
        })
}

impl Session
{
    /// Where a `step_out` of frame `index` of `thread` runs to (see [`OutTarget`]), reading
    /// as much of the stack as that takes.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::InvalidArgument`] when unwinding cannot recover the frame's caller,
    /// or an error from unwinding the stack.
    pub(super) fn step_out_target(&mut self, thread: ThreadId, index: usize) -> Result<OutTarget>
    {
        let mut search = CALLER_SEARCH;
        loop {
            let limit = index.saturating_add(search);
            let frames = self.stack_trace_for(thread, limit)?;
            if let Some(target) = out_target(&frames, index) {
                return Ok(target);
            }
            if frames.len() < limit {
                return Err(DebuggerError::InvalidArgument(format!(
                    "cannot recover the caller of frame {index}"
                )));
            }
            search = search.saturating_mul(2);
        }
    }

    /// For a `step_out` of `thread` at `pc`: the selected frame and its callers, outermost
    /// first, when the selected frame is an inlined frame at `pc`. `None` for a physical
    /// frame, another thread than the selected one, or a pc without logical frames.
    pub(super) fn selected_inline_exit(&mut self, thread: ThreadId, pc: Address) -> Option<Vec<FrameKey>>
    {
        if self.selected != Some(thread) {
            return None;
        }
        // The selection indexes the stack trace, whose first frames are the logical frames
        // at `pc`, innermost first, ending with the physical one.
        let selected = self.selected_frame;
        let logical = self.inline_frames_at(pc);
        if selected.saturating_add(1) >= logical.len() {
            return None;
        }
        Some(logical[selected..].iter().rev().map(FrameKey::of).collect())
    }

    /// Whether the inlined frame a `step_out` leaves (`exit`, outermost first) is still a
    /// logical frame at `pc`: the frames at `pc` begin with the same functions, and every
    /// frame of `exit` but the last has the same call site.
    pub(super) fn in_inline_frame(&mut self, exit: &[FrameKey], pc: Address) -> bool
    {
        let frames = self.inline_frames_at(pc);
        let outermost_first: Vec<&SymbolFrame> = frames.iter().rev().collect();
        begins_with(&outermost_first, exit)
    }

    /// Whether a `step_out` that left the inlined frame `exit` (outermost first) is at `pc`
    /// on code of that frame's caller without a source line (line 0 rows the compiler
    /// emits after an inlined body, an overflow check's branch): the caller's frames are
    /// still those at `pc`, and the caller's location there has no line. The step goes on
    /// to a line of the caller rather than stopping where no line can be shown.
    pub(super) fn in_caller_without_line(&mut self, exit: &[FrameKey], pc: Address) -> bool
    {
        let caller = exit.len().saturating_sub(1);
        let frames = self.inline_frames_at(pc);
        let outermost_first: Vec<&SymbolFrame> = frames.iter().rev().collect();
        let Some(frame) = outermost_first.get(caller.saturating_sub(1)) else {
            return false;
        };
        begins_with(&outermost_first, &exit[..caller])
            && frame
                .location
                .as_ref()
                .and_then(|location| location.line)
                .is_none_or(|line| line == 0)
    }

    /// A `step_out` of an inlined frame (`exit`, outermost first) stopped at `pc`, outside
    /// it. When the frame's caller is itself inlined and still at `pc`, the stop names that
    /// caller ([`inline_step_position`](Self::inline_step_position)), so a front end selects
    /// it rather than the physical function.
    pub(super) fn left_inline_frame(&mut self, thread: ThreadId, exit: &[FrameKey], pc: Address)
    {
        let caller = exit.len().saturating_sub(2);
        if caller == 0 {
            return;
        }
        let frames = self.inline_frames_at(pc);
        let outermost_first: Vec<&SymbolFrame> = frames.iter().rev().collect();
        let Some(frame) = outermost_first.get(caller) else {
            return;
        };
        let same_chain = outermost_first
            .iter()
            .zip(exit)
            .take(caller + 1)
            .all(|(frame, key)| frame.symbol.display_name() == key.function);
        if !same_chain {
            return;
        }
        self.inline_step = Some(super::InlineStep {
            generation: self.stop_generation,
            thread,
            position: super::location::frame_position(frame),
        });
    }
}
