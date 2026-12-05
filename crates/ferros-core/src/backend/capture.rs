//! Capture endpoints for a launched program's stdout and stderr.
//!
//! A front end whose own stdout carries protocol messages cannot let the program write
//! there. The platform layer implements [`StdioCapture`]: for each launch it makes the OS
//! endpoints (pipes, a pty) and hands back, per stream, a [`StdioSpec`] for the program
//! and a plain [`std::io::Read`] for the debugger, so no OS handle type appears here.
//! The `ferros-controller` crate consumes them: it reads each stream on its own thread and
//! publishes the text as output events, and uses a [`StreamProbe`] to publish everything
//! written before a stop ahead of that stop.
//!
//! These traits sit in `backend`, beside [`StdioSpec`], so a platform crate implements
//! them without depending on the controller.

use std::io::Read;

use super::StdioSpec;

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
    /// Kept alive until the launch returned, then dropped: whatever the platform must
    /// hold while the program opens its ends (for example the pipe write ends, which keep
    /// a reader from seeing end of file before the program has opened them).
    pub launch_guard: Box<dyn Send>,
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
