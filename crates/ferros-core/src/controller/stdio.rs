//! Capture of a launched program's stdout and stderr as [`ControllerEvent::Output`].
//!
//! A front end whose own stdout carries protocol messages (JSON, DAP) cannot let the
//! program write there. It spawns the controller with a [`StdioCapture`]
//! ([`Controller::spawn_capturing`](super::Controller::spawn_capturing)); each launch
//! then asks it for two [`CapturedStream`]s. The platform layer makes the OS endpoints
//! (FIFOs, a pty) and hands this crate only a [`StdioSpec`] for the program and a plain
//! [`std::io::Read`] for the debugger, so no OS handle type appears here.
//!
//! One reader thread per stream forwards each chunk it reads as an [`Output`] event on
//! the controller's event channel, decoded as lossy UTF-8 (a character split between
//! two reads is kept whole). Attached processes are never captured: their descriptors
//! are already open.
//!
//! ## Ordering
//!
//! Output events share the channel with every other event, so a front end sees one
//! order. Before the worker publishes [`ControllerEvent::Exited`] it waits for both
//! readers to reach end of file (every writer closed), at most
//! [`OUTPUT_DRAIN_TIMEOUT`]: output written right before the exit arrives before
//! `Exited`. A descendant that keeps a stream open past the timeout delays nothing; its
//! output still arrives, after `Exited`. A [`ControllerEvent::Stopped`] makes no such
//! promise: bytes written just before a stop can still be in the pipe and arrive after it.
//! Detaching a launched program abandons its readers: nothing it writes afterwards is
//! published, and a later launch does not wait for its streams.
//!
//! The event channel is unbounded: a program that writes faster than the front end
//! reads grows the queue without limit (a bound is issue #466).

use std::io::{ErrorKind, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use super::ControllerEvent;
use crate::backend::StdioSpec;

/// Longest time the worker waits for the readers to reach end of file before it
/// publishes [`ControllerEvent::Exited`].
pub const OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

/// Bytes read at once by a reader thread; one [`Output`] event carries at most this many.
const CHUNK: usize = 8192;

/// Which of the program's streams produced an [`Output`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputStream
{
    /// The program's standard output.
    Stdout,
    /// The program's standard error.
    Stderr,
}

impl OutputStream
{
    /// `"stdout"` or `"stderr"`, the name the wire protocols use.
    #[must_use]
    pub fn as_str(self) -> &'static str
    {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

/// Text the program wrote to a captured stream ([`ControllerEvent::Output`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output
{
    /// The stream it was written to.
    pub stream: OutputStream,
    /// The bytes read, as UTF-8; invalid sequences are replaced with U+FFFD.
    pub text: String,
}

/// One captured stream of a launch: where the program writes and where the debugger reads.
pub struct CapturedStream
{
    /// What the program's descriptor is connected to (`LaunchSpec::stdout` or
    /// `LaunchSpec::stderr`).
    pub spec: StdioSpec,
    /// The debugger's end. It must report end of file once every writer has closed.
    pub reader: Box<dyn Read + Send>,
}

/// The endpoints of one launch, from [`StdioCapture::open`].
pub struct CaptureEndpoints
{
    /// The program's stdout.
    pub stdout: CapturedStream,
    /// The program's stderr.
    pub stderr: CapturedStream,
    /// Kept alive until the launch returned, then dropped: whatever the platform must
    /// hold while the program opens its ends (a writer that keeps a FIFO from reporting
    /// end of file early, a directory to remove).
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

/// The reader threads of one launch.
pub(super) struct Readers
{
    /// One message from each reader when it ends.
    finished: Receiver<()>,
    running: usize,
    /// Set by [`abandon`](Self::abandon): the readers publish nothing more.
    abandoned: Arc<AtomicBool>,
}

impl Readers
{
    /// Start a reader thread for each stream; they publish on `publish`.
    pub(super) fn spawn(
        streams: [(OutputStream, Box<dyn Read + Send>); 2],
        publish: &Sender<ControllerEvent>,
    ) -> std::io::Result<Self>
    {
        let (done, finished) = mpsc::channel();
        let abandoned = Arc::new(AtomicBool::new(false));
        let mut running = 0;
        for (stream, reader) in streams {
            let publish = publish.clone();
            let done = done.clone();
            let abandoned = Arc::clone(&abandoned);
            std::thread::Builder::new()
                .name(format!("ferros-{}", stream.as_str()))
                .spawn(move || {
                    pump(stream, reader, |output| {
                        !abandoned.load(Ordering::SeqCst) && publish.send(ControllerEvent::Output(output)).is_ok()
                    });
                    let _ = done.send(());
                })?;
            running += 1;
        }
        Ok(Self {
            finished,
            running,
            abandoned,
        })
    }

    /// Stop publishing without waiting: the program was detached and keeps its streams,
    /// so they may never reach end of file. Each reader ends at its next read that
    /// returns; until then it stays blocked on the stream, publishing nothing.
    pub(super) fn abandon(self)
    {
        self.abandoned.store(true, Ordering::SeqCst);
    }

    /// Wait until every reader reached end of file, at most `timeout`. Readers still
    /// running then keep publishing on their own.
    pub(super) fn drain(mut self, timeout: Duration)
    {
        let deadline = Instant::now() + timeout;
        while self.running > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if self.finished.recv_timeout(left).is_err() {
                tracing::warn!(
                    "{} captured stream(s) still open {timeout:?} after the program ended; later output follows the exit",
                    self.running
                );
                return;
            }
            self.running -= 1;
        }
    }
}

/// Read `reader` to end of file, passing each chunk as an [`Output`] to `send` until it
/// returns `false`. A UTF-8 character split between reads is sent whole with the next one.
fn pump(stream: OutputStream, mut reader: Box<dyn Read + Send>, mut send: impl FnMut(Output) -> bool)
{
    let mut buffer = vec![0; CHUNK];
    let mut pending = Vec::new();
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => {
                tracing::warn!("reading the program's {}: {error}", stream.as_str());
                break;
            }
        };
        pending.extend_from_slice(&buffer[..read]);
        let text = take_text(&mut pending);
        if !text.is_empty() && !send(Output { stream, text }) {
            return;
        }
    }
    if !pending.is_empty() {
        let text = String::from_utf8_lossy(&pending).into_owned();
        let _ = send(Output { stream, text });
    }
}

/// Remove and decode the leading part of `bytes` that does not end in an incomplete UTF-8
/// character; the incomplete tail stays for the next read.
fn take_text(bytes: &mut Vec<u8>) -> String
{
    let keep = match std::str::from_utf8(bytes) {
        Ok(_) => 0,
        Err(error) => incomplete_tail(bytes, error.valid_up_to()),
    };
    let tail = bytes.split_off(bytes.len() - keep);
    let text = String::from_utf8_lossy(bytes).into_owned();
    *bytes = tail;
    text
}

/// Length of the incomplete UTF-8 character at the end of `bytes`, if any. `valid` is a
/// prefix length known to be valid UTF-8.
fn incomplete_tail(bytes: &[u8], valid: usize) -> usize
{
    // A character is at most four bytes: look for its lead byte among the last three.
    let start = bytes.len().saturating_sub(3).max(valid);
    for at in (start..bytes.len()).rev() {
        let lead = bytes[at];
        let width = match lead {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            // A continuation byte: keep looking for the lead.
            0x80..=0xBF => continue,
            _ => return 0,
        };
        let tail = bytes.len() - at;
        return if tail < width && std::str::from_utf8(&bytes[at..]).is_err_and(|e| e.error_len().is_none()) {
            tail
        } else {
            0
        };
    }
    0
}

#[cfg(test)]
mod tests
{
    use std::io::Cursor;

    use super::*;

    /// A reader that returns its chunks one per read.
    struct Chunks(Vec<Vec<u8>>);

    impl Read for Chunks
    {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize>
        {
            if self.0.is_empty() {
                return Ok(0);
            }
            let chunk = self.0.remove(0);
            buffer[..chunk.len()].copy_from_slice(&chunk);
            Ok(chunk.len())
        }
    }

    fn collect(reader: impl Read + Send + 'static) -> Vec<Output>
    {
        let mut outputs = Vec::new();
        pump(OutputStream::Stderr, Box::new(reader), |output| {
            outputs.push(output);
            true
        });
        outputs
    }

    #[test]
    fn chunks_are_forwarded_with_their_stream()
    {
        let outputs = collect(Cursor::new(b"hello\n".to_vec()));
        assert_eq!(
            outputs,
            vec![Output {
                stream: OutputStream::Stderr,
                text: "hello\n".to_owned()
            }]
        );
    }

    #[test]
    fn a_character_split_between_reads_stays_whole()
    {
        let snowman = "\u{2603}".as_bytes().to_vec();
        let reader = Chunks(vec![
            [b"a".as_slice(), &snowman[..1]].concat(),
            snowman[1..].to_vec(),
            b"b".to_vec(),
        ]);
        let text: String = collect(reader).into_iter().map(|output| output.text).collect();
        assert_eq!(text, "a\u{2603}b");
    }

    #[test]
    fn invalid_bytes_become_replacement_characters()
    {
        let text: String = collect(Chunks(vec![vec![b'x', 0xFF, b'y']]))
            .into_iter()
            .map(|output| output.text)
            .collect();
        assert_eq!(text, "x\u{FFFD}y");
    }

    #[test]
    fn an_incomplete_character_at_end_of_file_is_replaced()
    {
        let snowman = "\u{2603}".as_bytes();
        let text: String = collect(Chunks(vec![snowman[..2].to_vec()]))
            .into_iter()
            .map(|output| output.text)
            .collect();
        assert_eq!(text, "\u{FFFD}");
    }

    #[test]
    fn stream_names_match_the_wire_protocols()
    {
        assert_eq!(OutputStream::Stdout.as_str(), "stdout");
        assert_eq!(OutputStream::Stderr.as_str(), "stderr");
    }
}
