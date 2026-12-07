//! The selected stack frame.
//!
//! The selection is an index into the selected thread's backtrace, innermost first.
//! Inline frames count, in the same order as
//! [`Session::stack_trace`](super::Session::stack_trace). It is `0` after launch and
//! attach, after every resume, after every stop, and after
//! [`Session::select_thread`](super::Session::select_thread).
//!
//! A front end that reports a stop at a source position (the function and line its stop
//! banner names) selects that position's frame with
//! [`Session::select_frame_at`](super::Session::select_frame_at), so the variables it then
//! shows are those of the function it named (#586). In optimized code the innermost frame at
//! a pc is often an inlined callee (`core::hint::black_box`, an iterator adapter) while the
//! position names the function that owns the code.

use super::{Session, SourcePosition};
use crate::error::{DebuggerError, Result};
use crate::symbols::lines::normalize_path;
use crate::types::StackFrame;

/// Logical frames read when looking for a position's frame: the inline chain at one pc and
/// its physical frame. A longer chain is searched only as far as this.
const INLINE_CHAIN_LIMIT: usize = 64;

/// Logical frames read first when looking for a position's frame. Most inline chains end in
/// their physical frame within this many; a longer one is read again with twice as many,
/// up to [`INLINE_CHAIN_LIMIT`], so a stop does not walk the callers' frames.
const INLINE_CHAIN_FIRST: usize = 8;

impl Session
{
    /// Forget a frame chosen for the previous stop or thread.
    pub(super) fn reset_selected_frame(&mut self)
    {
        self.selected_frame = 0;
    }

    /// Index of the selected frame on the selected thread.
    ///
    /// `0` is the innermost frame. Inline frames count, in the same order as
    /// [`stack_trace`](Self::stack_trace). The index is `0` after [`launch`](Self::launch),
    /// [`attach`](Self::attach), every resume and step (including an internal resume the
    /// caller does not make itself), every stop, and [`select_thread`](Self::select_thread).
    /// Reading it does not require a stopped process: while the process is running the
    /// index is already `0`.
    #[must_use]
    pub fn selected_frame(&self) -> usize
    {
        self.selected_frame
    }

    /// Select frame `index` of the selected thread.
    ///
    /// `0` is the innermost frame. Inline frames count, as in
    /// [`stack_trace`](Self::stack_trace). An index past the last frame leaves the
    /// selection unchanged. On success the returned frame is that selection, from the
    /// same unwind that checked the index.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, [`DebuggerError::NoThreadSelected`] if the process has no
    /// thread, [`DebuggerError::InvalidArgument`] if `index` is past the last frame,
    /// or an error from unwinding the stack.
    pub fn select_frame(&mut self, index: usize) -> Result<StackFrame>
    {
        let mut frames = self.frames_through(index)?;
        self.selected_frame = index;
        Ok(frames.swap_remove(index))
    }

    /// Select the frame at the selected thread's pc that `position` names, and return its
    /// index.
    ///
    /// The candidates are the innermost physical frame and the frames inlined into it, which
    /// all share the stopped pc. The frame chosen is the innermost one whose function is
    /// `position`'s function and whose file and line are `position`'s; else the innermost
    /// one whose function is `position`'s; else frame `0`. So after a stop reported at
    /// `position` (a breakpoint site's position, or
    /// [`source_position`](Self::source_position) of the pc for a step), the selected frame
    /// is the frame of the function that report names, even when inlined callees sit
    /// in front of it.
    ///
    /// # Errors
    ///
    /// As for [`select_frame`](Self::select_frame). On error the selection is unchanged.
    pub fn select_frame_at(&mut self, position: &SourcePosition) -> Result<usize>
    {
        self.require_stopped()?;
        self.selected_or_error()?;
        let mut limit = INLINE_CHAIN_FIRST;
        let frames = loop {
            let frames = self.stack_trace(limit)?;
            let chain_ends = frames.iter().any(|frame| !frame.is_inlined());
            if chain_ends || frames.len() < limit || limit >= INLINE_CHAIN_LIMIT {
                break frames;
            }
            limit = limit.saturating_mul(2).min(INLINE_CHAIN_LIMIT);
        };
        let index = frame_at(&frames, position).unwrap_or(0);
        self.selected_frame = index;
        Ok(index)
    }

    /// The selected frame of the selected thread.
    ///
    /// This is [`stack_trace`](Self::stack_trace)'s frame at
    /// [`selected_frame`](Self::selected_frame). Later commands that show a value read
    /// this frame.
    ///
    /// # Errors
    ///
    /// As for [`select_frame`](Self::select_frame), including
    /// [`DebuggerError::InvalidArgument`] when the stored index is past the frames the
    /// stack now has.
    pub fn selected_stack_frame(&mut self) -> Result<StackFrame>
    {
        let index = self.selected_frame;
        let mut frames = self.frames_through(index)?;
        Ok(frames.swap_remove(index))
    }

    /// The selected thread's frames through `index`, or an error when `index` is past
    /// the last one. The selection is not changed.
    fn frames_through(&mut self, index: usize) -> Result<Vec<StackFrame>>
    {
        self.require_stopped()?;
        self.selected_or_error()?;
        let frames = self.stack_trace(index.saturating_add(1))?;
        if index >= frames.len() {
            return Err(DebuggerError::InvalidArgument(format!(
                "no frame {index} (the stack has {} frames)",
                frames.len()
            )));
        }
        Ok(frames)
    }
}

/// The index of the frame in `frames` (innermost first) that `position` names: see
/// [`Session::select_frame_at`].
pub(super) fn frame_at(frames: &[StackFrame], position: &SourcePosition) -> Option<usize>
{
    let function = position.function.as_deref()?;
    // The inline chain at the pc ends with the physical frame that owns it.
    let chain = frames
        .iter()
        .position(|frame| !frame.is_inlined())
        .map_or(frames, |physical| &frames[..=physical]);
    let named = |frame: &&StackFrame| frame.symbol.as_ref().is_some_and(|symbol| symbol.display_name() == function);
    let at_line = |frame: &&StackFrame| {
        frame.location.as_ref().is_some_and(|location| {
            position.file.as_deref() == Some(normalize_path(&location.file).as_str()) && position.line == location.line
        })
    };
    chain
        .iter()
        .filter(named)
        .find(at_line)
        .or_else(|| chain.iter().find(named))
        .map(|frame| frame.index)
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::types::{Address, FrameId, FrameKind, FrameStatus, SourceLocation, SymbolLanguage, SymbolName, ThreadId};

    const THREAD: ThreadId = ThreadId(1);

    /// Frames named `(function, file, line, inlined)`, innermost first.
    fn frames(specs: &[(&str, &str, u32, bool)]) -> Vec<StackFrame>
    {
        let physical = FrameId::new(THREAD, 0, 0, Address::new(0x1000), Address::new(0x2000));
        specs
            .iter()
            .enumerate()
            .map(|(index, &(function, file, line, inlined))| StackFrame {
                id: FrameId::new(
                    THREAD,
                    0,
                    u8::try_from(index).unwrap_or(u8::MAX),
                    Address::new(0x1000),
                    Address::new(0x2000),
                ),
                thread: THREAD,
                index,
                kind: if inlined {
                    FrameKind::Inlined {
                        physical,
                        depth: u8::try_from(index).unwrap_or(u8::MAX),
                    }
                } else {
                    FrameKind::Physical
                },
                pc: Address::new(0x1000),
                sp: Address::new(0x2000),
                fp: Address::new(0x2000),
                return_address: None,
                symbol: Some(SymbolName::from_debug_info(function.to_owned(), None, SymbolLanguage::Rust)),
                location: Some(SourceLocation {
                    file: file.to_owned(),
                    line: Some(line),
                    column: None,
                }),
                parameters: Vec::new(),
                status: FrameStatus::Complete,
            })
            .collect()
    }

    fn position(function: &str, file: &str, line: u32) -> SourcePosition
    {
        SourcePosition {
            function: Some(function.to_owned()),
            file: Some(file.to_owned()),
            line: Some(line),
        }
    }

    /// #586: an inlined `std` callee in front of the owning function; the position names
    /// the owner, so the owner's frame is chosen.
    #[test]
    fn the_owner_behind_an_inlined_callee()
    {
        let frames = frames(&[
            ("core::hint::black_box", "/std/hint.rs", 491, true),
            ("app::caller", "/src/main.rs", 12, false),
            ("app::main", "/src/main.rs", 40, false),
        ]);
        assert_eq!(frame_at(&frames, &position("app::caller", "/src/main.rs", 12)), Some(1));
    }

    /// A function inlined into itself twice: the frame at the position's line wins over an
    /// inner one of the same name.
    #[test]
    fn the_frame_at_the_line_wins_over_an_inner_namesake()
    {
        let frames = frames(&[
            ("app::step", "/src/main.rs", 5, true),
            ("app::step", "/src/./main.rs", 9, true),
            ("app::caller", "/src/main.rs", 20, false),
        ]);
        assert_eq!(frame_at(&frames, &position("app::step", "/src/main.rs", 9)), Some(1));
        assert_eq!(frame_at(&frames, &position("app::step", "/src/main.rs", 30)), Some(0));
    }

    /// Only the inline chain at the pc counts: a caller of the same name is never chosen,
    /// and a position with no function or an unknown one chooses nothing.
    #[test]
    fn only_the_chain_at_the_pc()
    {
        let frames = frames(&[
            ("core::hint::black_box", "/std/hint.rs", 491, true),
            ("app::recurse", "/src/main.rs", 12, false),
            ("app::main", "/src/main.rs", 40, false),
        ]);
        assert_eq!(frame_at(&frames, &position("app::main", "/src/main.rs", 40)), None);
        assert_eq!(frame_at(&frames, &SourcePosition::default()), None);
        assert_eq!(frame_at(&frames, &position("other", "/src/main.rs", 12)), None);
    }
}
