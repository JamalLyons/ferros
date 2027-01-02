//! The setting of `catch err` and what is told about it: how much of a program it covers, and
//! whether a recording is complete. `error_returns` does the work.

#[cfg(doc)]
use super::{MAX_ERROR_HITS, MAX_ERROR_SITES, Session};
#[cfg(doc)]
use crate::backend::StopEvent;

/// What a session does when the program passes an error up with `?`. More may come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum ErrorCatchMode
{
    /// Nothing. The default.
    #[default]
    Off,
    /// Stop with [`StopEvent::ErrorPropagated`].
    Stop,
    /// Note it for [`Session::error_chains`] and run on.
    Record,
}

/// Whether the errors of a program are being recorded, or were.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum ErrorRecording
{
    /// [`ErrorCatchMode::Record`] was not set in this run of the program.
    #[default]
    Never,
    /// It was set, and the program has not run since.
    NotRun,
    /// The program ran while it was set. It may have ended since, and the mode may have changed.
    Ran,
}

/// What a program's debug information tells about its own code, for errors that are not seen
/// ([`Session::is_own_code_optimized`] has what counts as its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OwnCode
{
    /// The main executable has none for Rust code of its own, as in a release build that does not
    /// ask for any. No `?` in such code is seen, also when there are traps in `std`. It may have no
    /// such code at all: a host in C that loads a Rust library looks the same when it is stripped.
    NoDebugInfo,
    /// None of it was compiled with optimization, as far as it has debug information.
    Unoptimized,
    /// At least a part was compiled with optimization, where the compiler may have removed a `?`.
    Optimized,
    /// It cannot be told whether it was optimized.
    Unknown,
}

impl OwnCode
{
    /// As [`Session::is_own_code_optimized`] answers.
    #[must_use]
    pub const fn is_optimized(self) -> Option<bool>
    {
        match self {
            Self::Optimized => Some(true),
            Self::Unoptimized => Some(false),
            Self::NoDebugInfo | Self::Unknown => None,
        }
    }
}

/// How far [`Session::set_error_catch`] reaches in the current process, and whether it still
/// does. A count of places and never the list, which can have thousands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ErrorCatchStatus
{
    /// What is done with an error.
    pub mode: ErrorCatchMode,
    /// Places with a trap now: none without a process, without debug information, or once a
    /// recording is full.
    pub sites: usize,
    /// Places that may have no trap, because there are too many ([`MAX_ERROR_SITES`]) or one could
    /// not be set. They are counted by image, so after a trap that failed some of them can have one.
    /// Errors passed up at the others are not seen. While recording, and for the recording afterwards, the most
    /// there were at a time. Kept once the program has ended.
    pub untrapped: usize,
    /// Passes through `?` recorded in this run, at most [`MAX_ERROR_HITS`]. An error has one for
    /// each function it passed.
    pub recorded: usize,
    /// The program passed up errors more often than was recorded, and the recording has ended: no
    /// later pass is in it. That can be so with fewer than [`MAX_ERROR_HITS`] of them, after
    /// many errors inside libraries or one that could not be read.
    pub truncated: bool,
    /// Whether there is a recording, which tells an empty one from none.
    pub recording: ErrorRecording,
    /// What is known about the program's own code; `None` until there was a process with
    /// [`mode`](Self::mode) on. Kept once the program has ended.
    pub own_code: Option<OwnCode>,
    /// The two sides, when a session made this.
    pub(super) sides: Option<Sides>,
}

/// What [`ErrorCatchStatus`] mixes when the recording is not of what happens now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Sides
{
    pub(super) program: Side,
    pub(super) recording: Side,
    /// The recording is that of a program that an `exec` replaced.
    pub(super) is_replaced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Side
{
    pub(super) untrapped: usize,
    pub(super) own_code: Option<OwnCode>,
}

impl ErrorCatchStatus
{
    /// The same about the current program only, for what the setting covers. It differs at a
    /// [`StopEvent::Exec`], where the recording is still the old program's: nothing was recorded
    /// of the new one yet.
    #[must_use]
    pub fn of_program(self) -> Self
    {
        let Some(sides) = self.sides else { return self };
        let mut status = self.with_side(sides.program);
        if sides.is_replaced {
            status.recorded = 0;
            status.truncated = false;
            status.recording = match self.mode {
                ErrorCatchMode::Record => ErrorRecording::NotRun,
                ErrorCatchMode::Off | ErrorCatchMode::Stop => ErrorRecording::Never,
            };
        }
        status
    }

    /// The same about the program and the time of the recording only, for what the list of errors
    /// lacks. It differs when the mode has changed to [`ErrorCatchMode::Stop`] since.
    #[must_use]
    pub fn of_recording(self) -> Self
    {
        self.sides.map_or(self, |sides| self.with_side(sides.recording))
    }

    fn with_side(self, side: Side) -> Self
    {
        Self {
            untrapped: side.untrapped,
            own_code: side.own_code,
            sides: None,
            ..self
        }
    }
}
