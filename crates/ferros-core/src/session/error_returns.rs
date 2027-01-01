//! `catch err`: where a program passes an error up with `?` (ADR 0005).
//!
//! For an `Err`, `?` calls `core::result::Result::from_residual`, which makes the value the
//! function returns; for an `Ok` it does not. So a private trap on that function is a stop at
//! every error passed up, with the error as its argument. Nothing has to be read from a return
//! value. An optimized build has the function inline at each `?`, so there is a trap after the
//! prologue of every copy with code of its own and at the start of every inlined one
//! ([`BinaryImage::call_targets`](crate::symbols::BinaryImage::call_targets)), in the program and
//! in each library with debug information, those loaded later included.
//!
//! # What is not seen
//!
//! - An error returned without `?` (`return Err(..)`, a `match`, the last expression).
//! - `?` in a function that returns something else than a `Result`, such as `Poll<Result<..>>`:
//!   it calls that type's `from_residual`. So does `?` on an `Option`.
//! - `?` that an optimized build has no code for: when the error goes on unchanged, the compiler
//!   can return the callee's whole `Result`. Two `?` it merged have one place, and the debug
//!   information may then not say which line it is, or what the error is.
//! - `?` in the later rounds of a loop that the compiler unrolled: the debug information describes
//!   all copies as one, whose start is that of the first (issue #1570).
//!
//! An optimized build can also let several `?` of a function share their end, so that one error
//! comes to two places. The second is passed over when the code leads from the first to it
//! without a choice (`error_paths`). Otherwise it counts as another error, mostly without a
//! line and a value (issue #1573).
//!
//! The debug information of an optimized build can name a place on the stack for an error that
//! the compiler did not store there, or not all of it. What is there reads as an error with wrong
//! values. So an error that has one such place for the whole `?` is not shown (issue #1571).
//!
//! # Whose errors
//!
//! Precompiled `std` and dependencies use `?` inside too. Such a hit belongs to the innermost
//! frame of the program's own code ([`FrameOrigin::User`]), whose call it happened in. Without
//! one (a runtime's own thread, code before `main`) no code of the program is concerned, and the
//! hit is passed over in both modes. When a frame may be missing from the stack, the hit counts:
//! it may be the program's.
//!
//! # Recording
//!
//! [`ErrorCatchMode::Record`] notes each hit and runs on; see `error_chains`.
//!
//! # Limits
//!
//! At most [`MAX_ERROR_SITES`] traps, so that a large program stays fast to start. An image
//! whose places do not fit gets none, and [`ErrorCatchStatus::untrapped`] says how many it has.
//! A run records [`MAX_ERROR_HITS`] hits. The next one takes the traps out, so a program that
//! makes errors all the time goes on at full speed (after a source step, if one is under way), and sets [`ErrorCatchStatus::truncated`].

use std::collections::{HashMap, HashSet};

use super::error_chains::{ErrorRecord, Hit, Place, UserFrame};
use super::error_paths::is_from_residual;
use super::exits::SiteOwner;
use super::{FrameScopeId, Session, SessionState, SourcePosition};
#[cfg(doc)]
use super::{MAX_ERROR_HITS, error_chains::ErrorChain};
use crate::backend::StopEvent;
use crate::breakpoints::BreakpointKind;
use crate::error::{DebuggerError, Result};
use crate::symbols::functions::{find_top, group_end};
use crate::types::origin::normalize_path;
use crate::types::{Address, BuildIdentity, FrameKind, FrameOrigin, FrameRegisters, StackFrame, SymbolName, ThreadId};
use crate::values::format::{FormatOptions, FormattedValue};
use crate::values::scope::has_one_place_in_memory;
use crate::values::{Path, Variable};

/// The function `?` calls to pass an error up.
const FROM_RESIDUAL: &str = "core::result::Result::from_residual";

/// Most traps `catch err` sets, over every image of the process.
///
/// Setting one takes about 12 microseconds on an Apple silicon Mac, so this many take well under
/// a second. The `ferros` program itself has about 2,600, a small one 130, nearly all in `std`.
pub const MAX_ERROR_SITES: usize = 50_000;

/// Frames read to find the program's own code.
const MAX_FRAMES: usize = 64;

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
    /// There is none for it, as in a release build that does not ask for any. No `?` in it is
    /// seen, also when there are traps in `std`.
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
    /// Errors recorded in this run, at most [`MAX_ERROR_HITS`].
    pub recorded: usize,
    /// The program passed up more errors than were recorded, and the recording has ended: no
    /// later error is in it. That can be so with fewer than [`MAX_ERROR_HITS`] of them, after
    /// many errors inside libraries or one that could not be read.
    pub truncated: bool,
    /// Whether there is a recording, which tells an empty one from none.
    pub recording: ErrorRecording,
    /// What is known about the program's own code; `None` until there was a process with
    /// [`mode`](Self::mode) on. Kept once the program has ended.
    pub own_code: Option<OwnCode>,
}

/// The error of a [`StopEvent::ErrorPropagated`] stop.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ErrorPropagation
{
    /// The thread that passed the error up.
    pub thread: ThreadId,
    /// The error, with its type when known. An optimized build may not say where it is; the
    /// value is then unavailable, with the reason.
    pub error: FormattedValue,
    /// The innermost frame of the program's own code, as an index into
    /// [`Session::stack_trace_for`], and where it is. `None` when a frame before it may be
    /// missing.
    pub origin: Option<(usize, SourcePosition)>,
}

/// The places in one image of the process.
struct ScannedImage
{
    load_address: u64,
    build_id: BuildIdentity,
    targets: Vec<Address>,
    /// Whether they have their traps.
    armed: bool,
}

/// A stop that was judged and is not reported yet, or the one reported last.
struct ErrorStop
{
    generation: u64,
    address: Address,
    /// Whether the user's breakpoints there have counted it.
    counted: bool,
    found: ErrorPropagation,
}

/// A place where a thread passed up an error, and the call of the function with the `?`.
#[derive(PartialEq)]
struct Passed
{
    address: Address,
    cfa: Address,
    scope: FrameScopeId,
}

/// What an arrival at a trap of `catch err` comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ErrorVerdict
{
    Stop,
    Pass,
}

/// Session state for `catch err`.
#[derive(Default)]
pub(super) struct ErrorReturns
{
    mode: ErrorCatchMode,
    /// The address of each trap, and the load address of its image. Who else needs the trap is
    /// worked out when it goes, so nothing has to be told when a breakpoint comes or goes.
    sites: HashMap<Address, u64>,
    scanned: Vec<ScannedImage>,
    stop: Option<ErrorStop>,
    /// Where each thread passed up an error last.
    passed: HashMap<ThreadId, Passed>,
    /// Places that had no trap when the traps were last looked after to stop at them.
    untrapped: usize,
    pub(super) record: ErrorRecord,
    /// The recording of the program that an `exec` replaced, until the new one runs.
    replaced: Option<ErrorRecord>,
}

impl ErrorReturns
{
    /// Whether errors are still looked for.
    fn active(&self) -> bool
    {
        match self.mode {
            ErrorCatchMode::Off => false,
            ErrorCatchMode::Stop => true,
            ErrorCatchMode::Record => !self.record.truncated,
        }
    }

    pub(super) fn any(&self) -> bool
    {
        !self.sites.is_empty()
    }

    /// Forget the program's traps and images. The mode stays, and so does the recording, which
    /// is asked for when the program has ended.
    pub(super) fn clear_process(&mut self)
    {
        self.sites.clear();
        self.scanned.clear();
        self.stop = None;
        self.passed.clear();
        self.record.retain_threads(&[]);
    }

    /// A new program starts a new recording.
    pub(super) fn clear_record(&mut self)
    {
        self.untrapped = 0;
        self.record = ErrorRecord::default();
        if self.mode == ErrorCatchMode::Record {
            self.record.recording = ErrorRecording::NotRun;
        }
        self.replaced = None;
    }

    /// The process replaced its program. What the old one did can be read until the new one
    /// runs, and nothing is added to it.
    pub(super) fn replace_program(&mut self)
    {
        let replaced = std::mem::take(&mut self.record);
        self.clear_record();
        self.replaced = Some(replaced);
    }

    /// The program runs.
    pub(super) fn note_run(&mut self)
    {
        self.replaced = None;
        if self.mode == ErrorCatchMode::Record {
            self.record.recording = ErrorRecording::Ran;
        }
    }

    /// The recording to show.
    pub(super) fn shown(&self) -> &ErrorRecord
    {
        self.replaced.as_ref().unwrap_or(&self.record)
    }

    /// Note how many places have no trap, after the traps were looked after.
    fn note_untrapped(&mut self)
    {
        let missed = self.scanned.iter().filter(|image| !image.armed);
        let missed = missed.map(|image| image.targets.len()).sum();
        match self.mode {
            ErrorCatchMode::Off => {}
            ErrorCatchMode::Stop => self.untrapped = missed,
            // A library with errors that were not seen can be gone again.
            ErrorCatchMode::Record => self.record.untrapped = self.record.untrapped.max(missed),
        }
    }

    /// The images are to be read again. The traps stay until then.
    pub(super) fn clear_cache(&mut self)
    {
        self.scanned.clear();
    }

    /// Every trap was taken out of the program to let it go. It may stay after all.
    pub(super) fn restored(&mut self)
    {
        for image in &mut self.scanned {
            image.armed = false;
        }
    }

    /// Only these threads are left. An id may name another thread later.
    pub(super) fn retain_threads(&mut self, threads: &[ThreadId])
    {
        self.record.retain_threads(threads);
        self.passed.retain(|thread, _| threads.contains(thread));
    }
}

impl Session
{
    /// What the session does when the program passes an error up with `?`.
    #[must_use]
    pub fn error_catch(&self) -> ErrorCatchMode
    {
        self.error_returns.mode
    }

    /// Stop when the program passes an error up with `?`, record it, or do neither. Kept
    /// across launches and attaches.
    ///
    /// Only `?` on a `Result` is seen, and only for an `Err`. An error returned another way
    /// (`return Err(..)`, a `match`) is not, nor is a `?` that an optimized build merged into
    /// its caller. In a program without debug information nothing is seen at all:
    /// [`error_catch_status`](Self::error_catch_status) says how much of the program is
    /// covered.
    ///
    /// Recording runs on by itself. It starts anew when the mode changes to
    /// [`ErrorCatchMode::Record`] and with each new program, and
    /// [`error_chains`](Self::error_chains) has it until then, also once the program has ended.
    /// At a [`StopEvent::Exec`] it still has that of the old program, until the new one runs.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotStopped`](crate::DebuggerError::NotStopped) while the process runs, or
    /// an error setting or removing a trap. If setting one fails, those already set are removed
    /// and the mode is [`ErrorCatchMode::Off`].
    pub fn set_error_catch(&mut self, mode: ErrorCatchMode) -> Result<()>
    {
        self.require_not_running()?;
        let changed = self.error_returns.mode != mode;
        if changed && mode == ErrorCatchMode::Record {
            self.error_returns.clear_record();
            self.error_returns.record.recording = ErrorRecording::NotRun;
        }
        if changed {
            // Errors may have gone unseen in between.
            self.error_returns.passed.clear();
        }
        if mode == ErrorCatchMode::Off {
            self.release_error_sites()?;
        }
        self.error_returns.mode = mode;
        if self.state == SessionState::Stopped {
            if self.error_returns.active()
                && let Err(error) = self.arm_error_sites()
            {
                self.error_returns.mode = ErrorCatchMode::Off;
                if let Err(cleanup) = self.release_error_sites() {
                    tracing::warn!("could not remove a trap for errors: {cleanup}");
                }
                return Err(error);
            }
            if self.error_returns.active() {
                self.error_returns.note_untrapped();
                self.note_own_code();
            }
            self.sync_image_load_hook();
        }
        Ok(())
    }

    /// How much of the program [`set_error_catch`](Self::set_error_catch) covers, and what was
    /// left out of the recording that [`error_chains`](Self::error_chains) has. At a
    /// [`StopEvent::Exec`] the recording is the old program's. `sites`, and in
    /// [`ErrorCatchMode::Stop`] also `untrapped` and `own_code`, are of the new one.
    #[must_use]
    pub fn error_catch_status(&self) -> ErrorCatchStatus
    {
        let state = &self.error_returns;
        let record = state.shown();
        ErrorCatchStatus {
            mode: state.mode,
            sites: state.sites.len(),
            untrapped: match state.mode {
                ErrorCatchMode::Stop => state.untrapped,
                ErrorCatchMode::Off | ErrorCatchMode::Record => record.untrapped,
            },
            recorded: record.recorded,
            truncated: record.truncated,
            recording: record.recording,
            own_code: match state.mode {
                ErrorCatchMode::Stop => state.record.own_code,
                ErrorCatchMode::Off | ErrorCatchMode::Record => record.own_code,
            },
        }
    }

    /// Whether the program's own code was compiled with optimization, as far as its debug
    /// information tells. If so, the compiler may have removed a `?`, and no error is seen there.
    ///
    /// The program's own code is that of its Rust crates in the main executable, other than the
    /// standard library, which always comes optimized, and dependencies that Cargo fetched
    /// ([`FrameOrigin::User`]). A dependency vendored into the workspace counts as its own.
    ///
    /// - `Some(true)`: at least one of them was. It need not be the one of interest.
    /// - `Some(false)`: none was, of those with debug information. One without leaves no trace.
    /// - `None`: it cannot be told. There is no debug information, some of it is missing, or the
    ///   compiler did not note it.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`](crate::DebuggerError::NotAttached) without a process, so ask
    /// before it ends, [`DebuggerError::NotStopped`](crate::DebuggerError::NotStopped) while it
    /// runs, or an error reading the main executable.
    pub fn is_own_code_optimized(&mut self) -> Result<Option<bool>>
    {
        self.require_stopped()?;
        Ok(self.main_image()?.is_own_code_optimized())
    }

    /// The error of the last stop, when that is a [`StopEvent::ErrorPropagated`].
    #[must_use]
    pub fn error_propagation(&self) -> Option<&ErrorPropagation>
    {
        matches!(self.last_stop, Some(StopEvent::ErrorPropagated { .. }))
            .then_some(self.error_returns.stop.as_ref())?
            .map(|stop| &stop.found)
    }

    // ---- Traps ----

    pub(super) fn is_error_trap(&self, address: Address) -> bool
    {
        self.error_returns.sites.contains_key(&address)
    }

    fn error_trap_enabled_at(&self, address: Address) -> bool
    {
        self.is_error_trap(address)
            && self
                .breakpoints
                .id_for_kind(address, BreakpointKind::Software)
                .and_then(|id| self.breakpoints.get(id))
                .is_some_and(|entry| entry.info.enabled)
    }

    /// Whether the loading of an image has to be noticed for `catch err`.
    pub(super) fn errors_need_image_loads(&self) -> bool
    {
        self.error_returns.active()
    }

    /// Set the traps of images that came while the program runs. It takes none out: a source
    /// step can wait at the same address.
    pub(super) fn cover_new_images(&mut self)
    {
        if self.error_returns.active() {
            self.sync_error_sites();
        }
    }

    /// Set the traps of images that came since, and take all out of a full recording.
    /// Requires a stopped session.
    pub(super) fn sync_error_sites(&mut self)
    {
        if self.state != SessionState::Stopped {
            return;
        }
        let synced = if self.error_returns.active() {
            let armed = self.arm_error_sites();
            self.error_returns.note_untrapped();
            self.note_own_code();
            armed
        } else {
            self.release_error_sites()
        };
        if let Err(error) = synced {
            tracing::warn!("could not set or remove a trap for errors: {error}");
        }
    }

    /// Take the traps out of the running program once its recording is full. Not in the middle
    /// of a source step, which can wait for a return to one of these places.
    pub(super) fn end_full_error_record(&mut self)
    {
        if self.error_returns.active() || !self.error_returns.any() {
            return;
        }
        let state = std::mem::replace(&mut self.state, SessionState::Stopped);
        self.sync_error_sites();
        self.state = state;
    }

    /// Note what the program's debug information tells about its own code, for when it has ended.
    fn note_own_code(&mut self)
    {
        if self.error_returns.record.own_code.is_some() {
            return;
        }
        let own_code = match self.main_image() {
            Ok(image) => match image.is_own_code_optimized() {
                Some(true) => OwnCode::Optimized,
                Some(false) => OwnCode::Unoptimized,
                None if image.lacks_own_debug_info() => OwnCode::NoDebugInfo,
                None => OwnCode::Unknown,
            },
            Err(DebuggerError::NoDebugInfo { .. }) => OwnCode::NoDebugInfo,
            Err(_) => OwnCode::Unknown,
        };
        self.error_returns.record.own_code = Some(own_code);
    }

    fn arm_error_sites(&mut self) -> Result<()>
    {
        // A failed listing is no evidence that any image is gone.
        if let Err(error) = self.load_images() {
            tracing::debug!("no traps for errors: listing images: {error}");
            return Ok(());
        }
        if let Some(gone) = self.scan_error_targets() {
            let mapped = self.mapped_addresses();
            self.forget_error_sites(|image| gone.contains(&image) || !mapped.contains(&image));
        }
        for index in 0..self.error_returns.scanned.len() {
            let image = &self.error_returns.scanned[index];
            if image.armed {
                continue;
            }
            let new = image.targets.iter().filter(|target| !self.is_error_trap(**target)).count();
            if self.error_returns.sites.len() + new > MAX_ERROR_SITES {
                continue;
            }
            let load_address = image.load_address;
            for target in image.targets.clone() {
                self.take_site(target)?;
                self.error_returns.sites.insert(target, load_address);
            }
            self.error_returns.scanned[index].armed = true;
        }
        Ok(())
    }

    /// Find the places in every image that was not read yet. `None` when nothing has changed,
    /// else the load addresses of known images that are gone, one that another image has taken
    /// included.
    fn scan_error_targets(&mut self) -> Option<Vec<u64>>
    {
        let listed: Vec<(u64, BuildIdentity)> = self
            .loaded_images
            .iter()
            .map(|image| (image.descriptor_load_address(), image.build_id()))
            .collect();
        let known = |image: &ScannedImage, &(load_address, build_id): &(u64, BuildIdentity)| {
            image.load_address == load_address && super::panics::same_scanned_image(image.build_id, build_id)
        };
        let mut gone = Vec::new();
        self.error_returns
            .scanned
            .retain_mut(|image| match listed.iter().find(|listed| known(image, listed)) {
                Some((_, build_id)) => {
                    image.build_id = image.build_id.or_later(*build_id);
                    true
                }
                None => {
                    gone.push(image.load_address);
                    false
                }
            });
        let new = listed
            .iter()
            .filter(|listed| !self.error_returns.scanned.iter().any(|image| known(image, listed)));
        let new: HashMap<u64, BuildIdentity> = new.copied().collect();
        if new.is_empty() {
            return (!gone.is_empty()).then_some(gone);
        }
        let main = self.main_image_path();
        let libraries = self.library_images();
        for (address, path) in main.iter().chain(&libraries) {
            let Some(&build_id) = new.get(&address.value()) else {
                continue;
            };
            let symbols = if main.as_ref().is_some_and(|(main, _)| main == address) {
                self.main_image().ok()
            } else {
                self.library_debug_info(*address, path)
            };
            let found = symbols.map(|symbols| symbols.call_targets(FROM_RESIDUAL));
            let targets = found.unwrap_or_else(|| Ok(Vec::new())).unwrap_or_else(|error| {
                tracing::debug!("no traps for errors in {}: {error}", path.display());
                Vec::new()
            });
            if !targets.is_empty() {
                tracing::debug!(sites = targets.len(), "places that pass errors up in {}", path.display());
            }
            self.error_returns.scanned.push(ScannedImage {
                load_address: address.value(),
                build_id,
                armed: targets.is_empty(),
                targets,
            });
        }
        Some(gone)
    }

    fn mapped_addresses(&self) -> HashSet<u64>
    {
        self.loaded_images
            .iter()
            .map(|image| image.descriptor_load_address())
            .collect()
    }

    /// Drop the traps of images that are `gone`, by load address, without a write to memory that
    /// may be something else by now.
    fn forget_error_sites(&mut self, gone: impl Fn(u64) -> bool)
    {
        let (gone, kept): (HashMap<_, _>, HashMap<_, _>) = std::mem::take(&mut self.error_returns.sites)
            .into_iter()
            .partition(|(_, image)| gone(*image));
        self.error_returns.sites = kept;
        for address in gone.into_keys() {
            if self.logical.iter().all(|breakpoint| breakpoint.site_at(address).is_none())
                && let Some(id) = self.breakpoints.id_for_kind(address, BreakpointKind::Software)
            {
                self.breakpoints.remove(id);
            }
        }
    }

    /// Take out every trap that no breakpoint of the user's needs. Those that could not be are
    /// kept for another try, and the first error is returned.
    fn release_error_sites(&mut self) -> Result<()>
    {
        if self.state != SessionState::Stopped || !self.error_returns.any() {
            return Ok(());
        }
        if self.load_images().is_ok() {
            let mapped = self.mapped_addresses();
            self.forget_error_sites(|image| !mapped.contains(&image));
        }
        let mut result = Ok(());
        // `release_site` keeps what `is_error_trap` still names.
        for (address, image) in std::mem::take(&mut self.error_returns.sites) {
            let Some(id) = self.breakpoints.id_for_kind(address, BreakpointKind::Software) else {
                continue;
            };
            let shared = self
                .logical
                .iter()
                .any(|breakpoint| !breakpoint.hardware && breakpoint.site_at(address).is_some());
            let owner = if shared { SiteOwner::Disabled } else { SiteOwner::Private };
            if let Err(error) = self.release_site(id, &owner) {
                self.error_returns.sites.insert(address, image);
                result = result.and(Err(error));
            }
        }
        self.error_returns.restored();
        result
    }

    // ---- Hits ----

    /// What `catch err` makes of the arrival of `thread` at `address`: nothing when it has no
    /// trap there. A hit that is recorded is so once per arrival, as the caller notes it as
    /// counted.
    pub(super) fn judge_error_hit(&mut self, thread: ThreadId, address: Address) -> Option<ErrorVerdict>
    {
        if !self.error_trap_enabled_at(address) {
            return None;
        }
        if self.judged_error(thread, address).is_some() {
            return Some(ErrorVerdict::Stop);
        }
        if !self.error_returns.active() {
            return Some(ErrorVerdict::Pass);
        }
        // One stop of the program, so its stack is read once.
        Some(self.with_stopped_process(|session| {
            let hit = session.error_hit(thread);
            if hit.as_ref().is_ok_and(|hit| session.is_rest_of_last(thread, address, hit)) {
                return ErrorVerdict::Pass;
            }
            if session.error_returns.mode == ErrorCatchMode::Stop {
                return session.stop_at_error(thread, address, hit);
            }
            match hit {
                Ok(hit) => session.record_error(thread, hit),
                Err(error) => {
                    tracing::warn!("could not record an error: {error}");
                    session.error_returns.record.truncated = true;
                }
            }
            ErrorVerdict::Pass
        }))
    }

    /// Whether `hit` of `thread` at `address` is more of the `?` that it passed last. An
    /// optimized build can share the end of several `?` of a function: a thread then comes from
    /// the place of its own one to the shared one.
    ///
    /// It is when the thread was sure to come here, in the same call of the function. A `?`
    /// returns from it, so no other can be on the way.
    fn is_rest_of_last(&mut self, thread: ThreadId, address: Address, hit: &Hit) -> bool
    {
        let question = hit.stack.first();
        let here = question.and_then(|question| {
            Some(Passed {
                address,
                cfa: question.cfa?,
                scope: self.place_scope(question)?,
            })
        });
        let last = self.error_returns.passed.remove(&thread);
        let Some(here) = here else { return false };
        let is_rest = last.is_some_and(|last| {
            last.cfa == here.cfa
                && last.scope == here.scope
                && last.address != address
                && self.surely_reaches(last.address, address, &here.scope)
        });
        self.error_returns.passed.insert(thread, here);
        is_rest
    }

    /// Whether `thread` is at an error that is stopped at and that the user's breakpoints there
    /// have counted.
    pub(super) fn is_counted_error_stop(&mut self, thread: ThreadId, address: Address) -> bool
    {
        self.judged_error(thread, address).is_some_and(|stop| stop.counted)
    }

    fn judged_error(&mut self, thread: ThreadId, address: Address) -> Option<&mut ErrorStop>
    {
        let generation = self.stop_generation;
        self.error_returns
            .stop
            .as_mut()
            .filter(|stop| stop.generation == generation && stop.address == address && stop.found.thread == thread)
    }

    fn stop_at_error(&mut self, thread: ThreadId, address: Address, hit: Result<Hit>) -> ErrorVerdict
    {
        let (error, origin) = match hit {
            Ok(hit) => match hit.user {
                UserFrame::None => return ErrorVerdict::Pass,
                UserFrame::At(index, position) => (hit.error, Some((index, position))),
                UserFrame::Unknown => (hit.error, None),
            },
            Err(error) => (FormattedValue::unavailable(None, error), None),
        };
        self.error_returns.stop = Some(ErrorStop {
            generation: self.stop_generation,
            address,
            counted: false,
            found: ErrorPropagation { thread, error, origin },
        });
        ErrorVerdict::Stop
    }

    /// The user's breakpoints at the place of a judged stop have counted it.
    pub(super) fn note_error_stop_counted(&mut self, thread: ThreadId, address: Address)
    {
        if let Some(stop) = self.judged_error(thread, address) {
            stop.counted = true;
        }
    }

    /// The stop to report for a breakpoint stop of `thread` at `address`, and the frame to
    /// select, when that is an error `catch err` stops at. A breakpoint of the user's there
    /// counts the hit as well.
    pub(super) fn error_stop(&mut self, thread: ThreadId, address: Address) -> Option<(StopEvent, usize)>
    {
        if self.error_returns.mode != ErrorCatchMode::Stop
            || self.judge_error_hit(thread, address) != Some(ErrorVerdict::Stop)
        {
            return None;
        }
        let stop = self.judged_error(thread, address)?;
        let counted = std::mem::replace(&mut stop.counted, true);
        let error = stop.found.error.is_available().then(|| stop.found.error.text.clone());
        let frame = stop.found.origin.as_ref().map_or(0, |(index, _)| *index);
        if !counted {
            self.breakpoints.record_hit(address);
            self.record_logical_hit(address);
        }
        let event = StopEvent::ErrorPropagated {
            thread,
            pc: address,
            error,
        };
        Some((event, frame))
    }

    /// Read where `thread` is and what it passes up.
    fn error_hit(&mut self, thread: ThreadId) -> Result<Hit>
    {
        let trace = self.stack_trace_with_registers_for(thread, MAX_FRAMES)?;
        // What the function itself calls can be inline at its first instruction.
        // So can the conversion, which is not where the `?` is.
        let function = trace.frames().iter().position(is_from_residual).unwrap_or(0);
        let places = trace.frames().iter().enumerate().skip(function + 1);
        let stack = places.map(|(index, frame)| Place {
            cfa: trace.frame_registers(index).and_then(FrameRegisters::cfa),
            pc: trace.lookup_address(index).unwrap_or(frame.pc),
            kind: frame.kind,
            symbol: frame.symbol.clone(),
            at: frame.location.as_ref().and_then(|location| {
                let column = location.column.filter(|column| *column != 0)?;
                Some((location.file.clone(), location.line?, column))
            }),
            origin: frame.origin(),
        });
        let stack = stack.collect();
        let is_user = |frame: &StackFrame| frame.index > function && frame.origin() == FrameOrigin::User;
        let certain = self.certain_frames(thread, MAX_FRAMES, is_user)?;
        let user = match certain.last() {
            Some(frame) if is_user(frame) => UserFrame::At(frame.index, frame_position(frame)),
            _ if certain.len() == trace.frames().len() && certain.len() < MAX_FRAMES => UserFrame::None,
            _ => UserFrame::Unknown,
        };
        let types = trace
            .frames()
            .get(function)
            .and_then(|frame| error_types(frame.symbol.as_ref()?));
        let error = match user {
            // Nothing is made of it.
            UserFrame::None => FormattedValue::unavailable(None, "not read"),
            _ => {
                let type_name = types.as_ref().map(|(from, _)| from.clone());
                let frame = trace.frames().get(function);
                let pc = trace.lookup_address(function);
                if frame.zip(pc).is_some_and(|(frame, pc)| self.can_be_stale(pc, frame.kind)) {
                    FormattedValue::unavailable(type_name, "optimized: the compiler may not have stored it")
                } else {
                    self.passed_error(thread, function, type_name)
                }
            }
        };
        Ok(Hit {
            error,
            types,
            stack,
            user,
            is_optimized: trace.frames().get(function).is_some_and(StackFrame::is_inlined),
        })
    }

    /// Whether the argument of the frame of `kind` at `pc` can read as what was in its place before.
    /// The compiler can leave out a store and keep the value in a register, and still name the
    /// place on the stack (issue #1571).
    fn can_be_stale(&self, pc: Address, kind: FrameKind) -> bool
    {
        let image = self.symbols.image_for_address(pc);
        image.is_some_and(|image| {
            let Some(pc) = image.file_address(pc) else { return false };
            let frames = image.dwarf_frames(pc).ok().flatten();
            image.is_optimized(pc) != Some(false) && frames.is_some_and(|frames| has_one_place_in_memory(&frames, kind))
        })
    }

    /// The error that frame `function` of `thread`, a `from_residual`, was called with: the one
    /// in its argument.
    ///
    /// An optimized build may not say where the argument is. Then the error is not known. The
    /// variables of the function and of its caller that could have the same value were seen to
    /// be missing with it every time, and no other is certain to be this error.
    fn passed_error(&mut self, thread: ThreadId, function: usize, type_name: Option<String>) -> FormattedValue
    {
        let variables = self.frame_variables_for(thread, function).unwrap_or_default();
        let argument = variables.iter().find(|variable| variable.name == "residual");
        let error = argument.and_then(|argument| self.error_inside(argument, FormatOptions::default()));
        match error {
            Some(error) if error.is_available() => error,
            Some(error) => {
                let reason = error.unavailable.unwrap_or_default();
                FormattedValue::unavailable(type_name.or(error.type_name), reason)
            }
            None => FormattedValue::unavailable(type_name, "no variable information"),
        }
    }

    /// The error in `residual`, a `Result` that can only be an `Err`.
    fn error_inside(&mut self, residual: &Variable, options: FormatOptions) -> Option<FormattedValue>
    {
        let path: Path = Path::parse("residual.0").ok()?;
        // The path cannot be followed when the whole is unavailable; the whole says why.
        let error = self.format_path(residual, &path, options);
        Some(error.unwrap_or_else(|error| {
            let whole = self.format_variable(residual, options);
            FormattedValue::unavailable(None, whole.unavailable.unwrap_or_else(|| error.to_string()))
        }))
    }
}

/// Whether the compiler made `variable` for the error a `?` passes up.
pub(super) fn is_made_by_question_mark(variable: &Variable) -> bool
{
    let ty = variable.type_name.as_deref().unwrap_or_default();
    variable.name == "residual"
        && ["Result<!,", "Result<core::convert::Infallible,"]
            .iter()
            .any(|made| ty.contains(made))
}

fn frame_position(frame: &StackFrame) -> SourcePosition
{
    SourcePosition {
        function: frame.symbol.as_ref().map(|symbol| symbol.display_name().to_owned()),
        file: frame.location.as_ref().map(|location| normalize_path(&location.file)),
        line: frame.location.as_ref().and_then(|location| location.line),
    }
}

/// The types `E` and `F` of `<Result<T, F> as FromResidual<Result<Infallible, E>>>::from_residual`.
/// Only Rust's own mangling has them; the older one leaves the parameters' names.
fn error_types(symbol: &SymbolName) -> Option<(String, String)>
{
    if !symbol.raw().trim_start_matches('_').starts_with('R') {
        return None;
    }
    let name = symbol.display_name();
    let end = group_end(name).filter(|_| name.starts_with('<'))?;
    let implementation = name.get(1..end)?;
    let split = find_top(implementation, " as ")?;
    let made = last_argument(implementation.get(..split)?)?;
    let from = last_argument(implementation.get(split..)?).and_then(last_argument)?;
    Some((from.to_owned(), made.to_owned()))
}

/// The last argument of a generic type, `F` of `Result<T, F>`.
fn last_argument(name: &str) -> Option<&str>
{
    let open = name.find('<')?;
    let mut rest = name.get(open + 1..)?.strip_suffix('>')?;
    while let Some(comma) = find_top(rest, ", ") {
        rest = rest.get(comma + 2..)?;
    }
    Some(rest)
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::types::SymbolLanguage;

    fn types(raw: &str, display: &str) -> Option<(String, String)>
    {
        let symbol = SymbolName::from_debug_info(raw.to_owned(), Some(display.to_owned()), SymbolLanguage::Rust);
        error_types(&symbol)
    }

    #[test]
    fn the_name_of_from_residual_has_both_error_types()
    {
        let name = "<core::result::Result<(u8, app::Ok<u8, u8>), app::Outer<u8, u16>> as \
                    core::ops::try_trait::FromResidual<core::result::Result<!, app::Inner<fn(u8) -> u8, \
                    u8>>>>::from_residual";
        let expected = ("app::Inner<fn(u8) -> u8, u8>".to_owned(), "app::Outer<u8, u16>".to_owned());
        assert_eq!(types("_RNvX", name), Some(expected));
        assert_eq!(types("_ZN4core6result", name), None, "the older mangling has no types");
        assert_eq!(types("_RNvX", "app::from_residual"), None);
    }
}
