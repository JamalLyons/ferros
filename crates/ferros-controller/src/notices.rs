//! Notices: warnings that go with a message instead of failing it.
//!
//! A [`Notice`] is about the process ([`Requester::process_notices`]), a stop
//! ([`StopDetails::notices`]) or a frame's variables ([`Requester::frame_notices`]). Every
//! front end reads them there, prints the same text and, on the wire, sends the same code
//! (`notices` in JSON contract v1), so a new warning is a new [`NoticeCode`] and nothing else.
//!
//! [`Requester::process_notices`]: crate::Requester::process_notices
//! [`Requester::frame_notices`]: crate::Requester::frame_notices
//! [`StopDetails::notices`]: crate::StopDetails::notices

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use ferros_core::session::{Session, SourcePosition};
use ferros_core::types::{Address, ThreadId};

/// A warning about what a message says. [`Display`](fmt::Display) is the line a text front
/// end prints: `note: <message>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Notice
{
    /// What it is about, for a program.
    pub code: NoticeCode,
    /// What it says, for a person: one line, without the code.
    pub message: String,
}

impl Notice
{
    /// The notice `code` with `message`.
    #[must_use]
    pub fn new(code: NoticeCode, message: impl Into<String>) -> Self
    {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for Notice
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "note: {}", self.message)
    }
}

/// What a [`Notice`] is about. An open list: a later ferros may add codes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NoticeCode
{
    /// The source file changed after the program was built, so the text shown for a line may
    /// not be what was compiled.
    SourceStale,
    /// The build has no variable information: an empty list does not mean that the function
    /// has no variables.
    NoVariableInfo,
    /// The program comes from a compiler newer than the last one ferros was verified with.
    UnverifiedCompiler,
    /// The build recorded the source file without its directory, and no file was found for it.
    SourceNotFound,
    /// A code this build does not know, as a protocol client received it. This crate never
    /// makes one.
    Unrecognized(String),
}

impl NoticeCode
{
    /// Every code this build knows, in contract order.
    pub const ALL: [Self; 4] = [
        Self::SourceStale,
        Self::NoVariableInfo,
        Self::UnverifiedCompiler,
        Self::SourceNotFound,
    ];

    /// The code's stable name (`source_stale`), or an unrecognized one's text.
    #[must_use]
    pub fn as_str(&self) -> &str
    {
        match self {
            Self::SourceStale => "source_stale",
            Self::NoVariableInfo => "no_variable_info",
            Self::UnverifiedCompiler => "unverified_compiler",
            Self::SourceNotFound => "source_not_found",
            Self::Unrecognized(name) => name,
        }
    }
}

impl fmt::Display for NoticeCode
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.write_str(self.as_str())
    }
}

/// The code named `name`; [`NoticeCode::Unrecognized`] keeps a name this build does not know.
impl From<String> for NoticeCode
{
    fn from(name: String) -> Self
    {
        Self::ALL
            .into_iter()
            .find(|code| code.as_str() == name)
            .unwrap_or(Self::Unrecognized(name))
    }
}

/// What a [`Notice`] is attached to, for a test that adds one by hand
/// ([`Requester::add_notice`](crate::Requester::add_notice)).
#[cfg(any(test, feature = "test-util"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticePlace
{
    /// The process ([`Requester::process_notices`](crate::Requester::process_notices)).
    Process,
    /// Every stop ([`StopDetails::notices`](crate::StopDetails::notices)).
    Stop,
    /// Every frame's variables ([`Requester::frame_notices`](crate::Requester::frame_notices)).
    Frame,
}

/// The [`NoticeCode::SourceStale`] notice for a stop at `position`, whose code is at `code`:
/// its file changed after the image that holds the code was built.
///
/// The two modification times are compared, so a file saved without a change counts as
/// changed, and an edit older than the image file (a program copied or signed after the edit)
/// is not seen. A relative path is relative to the build, not to ferros: no front end reads
/// text for one here, and it gets no notice.
pub(crate) fn source_stale(session: &Session, position: &SourcePosition, code: Address) -> Option<Notice>
{
    let file = position.line.and(position.file.as_deref())?;
    if !Path::new(file).is_absolute() {
        return None;
    }
    let (image, built) = session.image_modified(code)?;
    let changed = std::fs::metadata(file).and_then(|metadata| metadata.modified()).ok()?;
    (changed > built).then(|| {
        Notice::new(
            NoticeCode::SourceStale,
            format!(
                "{file} changed after {} was built: its lines may not be the ones that were compiled",
                image.display()
            ),
        )
    })
}

/// The [`NoticeCode::SourceNotFound`] notices: one for each file, with the first stop in it.
#[derive(Debug, Default)]
pub(crate) struct MissingSources
{
    /// By file: the generation of the stop that has its notice, which `status` reads again.
    said: HashMap<String, u64>,
}

impl MissingSources
{
    /// The notice for the current stop, at `position` whose code is at `code`.
    pub(crate) fn at_stop(&mut self, session: &Session, position: &SourcePosition, code: Address) -> Option<Notice>
    {
        let missing = session.missing_source(code, position)?;
        let stop = session.stop_generation();
        if *self.said.entry(missing.recorded.clone()).or_insert(stop) != stop {
            return None;
        }
        // `.` is the start of every relative path.
        let from = if missing.recorded.starts_with('/') { "FROM" } else { "." };
        Some(Notice::new(
            NoticeCode::SourceNotFound,
            format!("{missing}; name the directory it is in with --source-map {from}=DIR"),
        ))
    }
}

/// The [`NoticeCode::NoVariableInfo`] notice for frame `index` of `thread`: its function
/// comes from a build without variable information, so it has none to list.
pub(crate) fn no_variable_info(session: &mut Session, thread: ThreadId, index: usize) -> Option<Notice>
{
    match session.no_variable_info(thread, index) {
        Ok(missing) => missing.map(|missing| Notice::new(NoticeCode::NoVariableInfo, missing.to_string())),
        Err(error) => {
            tracing::debug!("cannot tell whether frame {index} has variable information: {error}");
            None
        }
    }
}

/// The [`NoticeCode::UnverifiedCompiler`] notice of a session: the first one found is the only
/// one, and goes with one message.
///
/// The compiler is known once the session has read an image's debug information. That is at
/// the start when a breakpoint was set before it, and else before the first stop in the
/// program or the first value; a library's may be read later still. So every message that
/// can carry a notice looks for it, and the first one after it is known has it.
#[derive(Debug, Default)]
pub(crate) struct Compiler
{
    found: Option<(Notice, CarriedBy)>,
}

/// The message that carries the [`Compiler`] notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CarriedBy
{
    /// The one that says the process started.
    Start,
    /// The one about the stop of this generation, which `status` reads again.
    Stop(u64),
    /// The first list of variables, when no stop came before it (after an attach).
    Variables,
}

impl Compiler
{
    /// The notice for the message that says the process started.
    pub(crate) fn at_start(&mut self, session: &mut Session) -> Option<Notice>
    {
        self.find(session, CarriedBy::Start);
        self.carried_by(CarriedBy::Start)
    }

    /// The notice for the message about the current stop.
    pub(crate) fn at_stop(&mut self, session: &mut Session) -> Option<Notice>
    {
        let stop = CarriedBy::Stop(session.stop_generation());
        self.find(session, stop);
        self.carried_by(stop)
    }

    /// The notice for a list of variables: once, because each `locals` is a message of its own.
    pub(crate) fn with_variables(&mut self, session: &mut Session) -> Option<Notice>
    {
        self.find(session, CarriedBy::Variables)
            .then(|| self.carried_by(CarriedBy::Variables))
            .flatten()
    }

    /// Look for the notice, for `message` to carry. Whether it was found just now.
    fn find(&mut self, session: &mut Session, message: CarriedBy) -> bool
    {
        if self.found.is_some() {
            return false;
        }
        self.found = session
            .take_unverified_compiler()
            .map(|compiler| (Notice::new(NoticeCode::UnverifiedCompiler, compiler.to_string()), message));
        self.found.is_some()
    }

    fn carried_by(&self, message: CarriedBy) -> Option<Notice>
    {
        let (notice, carrier) = self.found.as_ref()?;
        (*carrier == message).then(|| notice.clone())
    }
}

/// The notices tests attach to the messages the worker answers with
/// ([`Requester::add_notice`](crate::Requester::add_notice)). The real ones are found when a
/// message needs them: [`source_stale`], [`MissingSources`], [`no_variable_info`] and [`Compiler`].
#[derive(Debug, Default)]
pub(crate) struct Notices
{
    /// About the process.
    pub process: Vec<Notice>,
    /// About a stop that did not end the program.
    pub stop: Vec<Notice>,
    /// About a frame's variables.
    pub frame: Vec<Notice>,
}

#[cfg(any(test, feature = "test-util"))]
impl Notices
{
    /// Attach `notice` to `place`.
    pub(crate) fn add(&mut self, place: NoticePlace, notice: Notice)
    {
        match place {
            NoticePlace::Process => self.process.push(notice),
            NoticePlace::Stop => self.stop.push(notice),
            NoticePlace::Frame => self.frame.push(notice),
        }
    }
}

#[cfg(test)]
mod tests
{
    use super::{Notice, NoticeCode};

    #[test]
    fn codes_round_trip_through_their_names()
    {
        for code in NoticeCode::ALL {
            assert_eq!(NoticeCode::from(code.as_str().to_owned()), code);
        }
        let later = NoticeCode::from("added_later".to_owned());
        assert_eq!(later, NoticeCode::Unrecognized("added_later".to_owned()));
        assert_eq!(later.to_string(), "added_later");
    }

    #[test]
    fn a_notice_prints_as_a_note_line()
    {
        let notice = Notice::new(NoticeCode::SourceStale, "main.rs changed after the build");
        assert_eq!(notice.to_string(), "note: main.rs changed after the build");
    }
}
