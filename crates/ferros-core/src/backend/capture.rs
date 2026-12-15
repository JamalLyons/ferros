//! Capture endpoints for a launched program's stdout and stderr, and optionally its stdin.
//!
//! A front end whose own stdout carries protocol messages cannot let the program write
//! there. The platform layer implements [`StdioCapture`]: for each launch it makes the OS
//! endpoints (pipes, a pty) and hands back, per stream, a [`StdioSpec`] for the program
//! and a plain [`std::io::Read`] for the debugger, so no OS handle type appears here.
//! The `ferros-controller` crate consumes them: it reads each stream on its own thread and
//! publishes the text as output events, and uses a [`StreamProbe`] to publish everything
//! written before a stop ahead of that stop.
//!
//! A program the debugger detaches keeps its end of each stream, and the debugger's
//! readers go when it exits. [`OutputHandoff`] lets the platform keep those streams read
//! past that point, so the program's next write does not fail.
//!
//! A platform may also connect the program to a terminal it holds (a pseudo-terminal):
//! [`CaptureEndpoints::stdin`] then carries the debugger's writing end of the program's
//! stdin, so an interactive program reads what a front end types.
//!
//! These traits sit in `backend`, beside [`StdioSpec`], so a platform crate implements
//! them without depending on the controller.

use std::io::{Read, Write};

use super::{ProcessGroup, StdioSpec};

/// One captured stream of a launch: where the program writes and where the debugger reads.
pub struct CapturedStream
{
    /// What the program's descriptor is connected to ([`LaunchSpec::stdout`](super::LaunchSpec::stdout) or
    /// [`LaunchSpec::stderr`](super::LaunchSpec::stderr)).
    pub spec: StdioSpec,
    /// The debugger's end. It must report end of file once every writer has closed.
    pub reader: Box<dyn Read + Send>,
    /// Looks into the same stream as `reader`, so the worker can publish everything
    /// written before a stop ahead of the controller's stop event.
    /// `None`: the stream is not settled at stops.
    pub probe: Option<Box<dyn StreamProbe>>,
}

impl std::fmt::Debug for CapturedStream
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("CapturedStream")
            .field("spec", &self.spec)
            .field("probe", &self.probe.is_some())
            .finish_non_exhaustive()
    }
}

/// A launched program's stdin when the platform connects it to a terminal the debugger
/// writes to ([`CaptureEndpoints::stdin`]).
pub struct CapturedInput
{
    /// What the program's stdin is connected to; replaces
    /// [`LaunchSpec::stdin`](super::LaunchSpec::stdin).
    pub spec: StdioSpec,
    /// The debugger's end: bytes written here are what the program reads.
    ///
    /// A write must not block: when the terminal takes no more bytes now (its input
    /// queue is full because the program is not reading), it fails with
    /// [`std::io::ErrorKind::WouldBlock`], or writes fewer bytes than given.
    pub writer: Box<dyn Write + Send>,
    /// The process group the program needs, replacing
    /// [`LaunchSpec::process_group`](super::LaunchSpec::process_group); `None` keeps the
    /// spec's. A terminal becomes the program's controlling terminal only in a session of
    /// its own ([`ProcessGroup::NewSession`]).
    pub process_group: Option<ProcessGroup>,
}

impl std::fmt::Debug for CapturedInput
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("CapturedInput")
            .field("spec", &self.spec)
            .field("process_group", &self.process_group)
            .finish_non_exhaustive()
    }
}

/// A view of a captured stream's buffer, from the platform: what lets the worker settle
/// the stream before it publishes a stop.
///
/// Both methods look at the stream [`CapturedStream::reader`] reads; only that reader
/// consumes it.
pub trait StreamProbe: Send + Sync
{
    /// Bytes written to the stream that no read has taken yet.
    ///
    /// # Errors
    ///
    /// The OS error asking; the stream is then not settled.
    fn unread(&self) -> std::io::Result<usize>;

    /// Block until a read of the stream would not block: bytes are waiting, or every
    /// writer closed (end of file). Returning early with neither is allowed but makes a
    /// stop wait (at most the drain timeout) for the read it lets start.
    ///
    /// # Errors
    ///
    /// The OS error waiting; the reader then reads without the probe and the stream is
    /// no longer settled.
    fn wait_readable(&self) -> std::io::Result<()>;
}

/// The endpoints of one launch, from [`StdioCapture::open`].
pub struct CaptureEndpoints
{
    /// The program's stdout.
    pub stdout: CapturedStream,
    /// The program's stderr.
    pub stderr: CapturedStream,
    /// The program's stdin, when the platform connects it to a terminal the debugger
    /// writes to. `None`: stdin stays as [`LaunchSpec::stdin`](super::LaunchSpec::stdin)
    /// says.
    pub stdin: Option<CapturedInput>,
    /// Kept alive until the launch returned, then dropped: whatever the platform must
    /// hold while the program opens its ends (for example the pipe write ends, which keep
    /// a reader from seeing end of file before the program has opened them).
    pub launch_guard: Box<dyn Send>,
    /// Called when the debugger detaches the program: keeps both streams read after the
    /// debugger exits. `None`: the streams are read only while the debugger runs, so a
    /// detached program's writes fail once it exits.
    pub handoff: Option<Box<dyn OutputHandoff>>,
}

impl std::fmt::Debug for CaptureEndpoints
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("CaptureEndpoints")
            .field("stdout", &self.stdout)
            .field("stderr", &self.stderr)
            .field("stdin", &self.stdin)
            .field("handoff", &self.handoff.is_some())
            .finish_non_exhaustive()
    }
}

/// Keeps a detached program's captured streams read once the debugger no longer reads
/// them. Implemented by the platform layer, which owns the OS endpoints.
///
/// Without it, the debugger's readers end when the debugger exits; a program still
/// writing to a pipe with no reader gets `SIGPIPE` (or an `EPIPE` error), which ends most
/// programs. Dropping it without calling [`hand_off`](Self::hand_off) releases whatever
/// it holds and changes nothing else.
pub trait OutputHandoff: Send
{
    /// Start reading (and discarding) both streams independently of the debugger's
    /// lifetime, until every writer has closed. The debugger's own readers may go on
    /// reading too; both discard what they read.
    ///
    /// # Errors
    ///
    /// The OS error starting the reader; the streams are then read only while the
    /// debugger runs.
    fn hand_off(self: Box<Self>) -> std::io::Result<()>;
}

/// Makes the capture endpoints of each launch. Implemented by the platform layer.
pub trait StdioCapture: Send
{
    /// Fresh endpoints for one launch (a relaunch asks again).
    ///
    /// # Errors
    ///
    /// The OS error making them; the launch then fails with it.
    fn open(&mut self) -> std::io::Result<CaptureEndpoints>;
}
