//! Capture of a launched program's stdout and stderr as [`ControllerEvent::Output`].
//!
//! A front end whose own stdout carries protocol messages (JSON, DAP) cannot let the
//! program write there. It spawns the controller with a [`StdioCapture`](crate::StdioCapture)
//! ([`Controller::spawn_capturing`](super::Controller::spawn_capturing)); each launch
//! then asks it for two [`CapturedStream`](crate::CapturedStream)s. The platform layer makes the OS endpoints
//! (pipes, a pty) and hands this crate only a [`StdioSpec`](ferros_core::backend::StdioSpec) for the program and a plain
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
//! [`ControllerOptions::output_drain_timeout`](super::ControllerOptions::output_drain_timeout)
//! ([`OUTPUT_DRAIN_TIMEOUT`] by default): output written right before the exit arrives
//! before `Exited` unless it was dropped by the queue bound, in which case a
//! [`ControllerEvent::OutputDropped`] marker sits where it was. A descendant that keeps
//! a stream open past the timeout delays nothing; its output still arrives, after
//! `Exited`, until the next launch or attach (see below).
//!
//! Before it publishes [`ControllerEvent::Stopped`] the worker settles each stream that
//! has a [`StreamProbe`], bounded by the same timeout: it waits until the stream holds no
//! unread byte and no chunk is between a read and its event. The program is suspended
//! then, so the stream holds a finite amount, and everything written before the stop
//! arrives before `Stopped` unless it was dropped by the queue bound, in which case a
//! [`ControllerEvent::OutputDropped`] marker sits where it was. This is exact, not a pause: a reader thread with a probe
//! reads only once [`StreamProbe::wait_readable`] says a read will not block, and marks
//! itself busy (under a lock) from before that read until its event is sent. The worker
//! checks "not busy and [`StreamProbe::unread`] is zero" under the same lock, so a byte
//! is either still in the stream or in a busy reader's hands. With empty streams the
//! check returns at once. An incomplete UTF-8 character at the end of what was read is
//! held for the next read and does not delay the stop; it is published with the bytes
//! that complete it. A stream without a probe (a platform that offers none, an in-memory
//! test stream) is not settled: bytes written just before a stop can arrive after it.
//!
//! Detaching a launched program abandons its readers: nothing it writes afterwards is
//! published, and a later launch does not wait for its streams. An abandoned reader keeps
//! reading, and discards what it reads, until end of file: the program still holds its
//! end of the stream, and closing the debugger's end would make its next write fail
//! (`SIGPIPE`). The reader thread ends when every writer has closed. The reader threads
//! end with the debugger's process, so on detach the worker also calls the launch's
//! [`OutputHandoff`](crate::OutputHandoff), when the platform gave one: it keeps the
//! streams read after the debugger exits.
//!
//! A stream still open past the drain timeout keeps being published after
//! [`ControllerEvent::Exited`] only until the next launch or attach starts. Its readers
//! are then abandoned, so the old program's output never mixes with the new one's.
//!
//! ## Input
//!
//! A platform may connect the program's stdin to a terminal it holds
//! ([`CapturedInput`](crate::CapturedInput)). The worker keeps that writer for the
//! launch and [`write_input`] writes through it for
//! [`Request::WriteInput`](super::Request::WriteInput), never blocking the worker: the
//! writer reports a full input queue, and the request answers with the count taken. The
//! writer goes when the program ends, is detached, or another start begins.
//!
//! The event channel bounds queued [`ControllerEvent::Output`] memory (approximate total
//! memory: text bytes plus [`OUTPUT_EVENT_OVERHEAD`](super::OUTPUT_EVENT_OVERHEAD) per
//! queued `Output` event) by
//! [`ControllerOptions::max_queued_output_bytes`](super::ControllerOptions::max_queued_output_bytes)
//! (default [`DEFAULT_MAX_QUEUED_OUTPUT_BYTES`](super::DEFAULT_MAX_QUEUED_OUTPUT_BYTES)),
//! coalescing consecutive chunks from the same stream and dropping the oldest queued
//! output (replaced with [`ControllerEvent::OutputDropped`]) when full so slow or idle
//! front ends cannot grow memory without limit.

use std::io::{ErrorKind, Read, Write};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ferros_core::backend::{CapturedStream, StreamProbe};

use super::ControllerEvent;
use super::events::EventSender;

/// Default of [`ControllerOptions::output_drain_timeout`](super::ControllerOptions::output_drain_timeout):
/// the longest time the worker waits for captured output before it publishes
/// [`ControllerEvent::Exited`] or [`ControllerEvent::Stopped`].
pub const OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

/// Bytes read at once by a reader thread; one [`Output`] event carries at most this many.
pub(super) const CHUNK: usize = 8192;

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

/// The reader threads of one launch. Dropping it abandons them: they publish nothing
/// more and read on, discarding, until end of file (see the module docs).
pub(super) struct Readers
{
    /// One message from each reader when it ends.
    finished: Receiver<()>,
    running: usize,
    /// Where the readers publish; taken (`None`) when they are abandoned.
    publish: Arc<Mutex<Option<EventSender>>>,
    /// The gate of each stream that has a probe.
    gates: Vec<(OutputStream, Arc<Gate>)>,
}

/// A probed stream's reader state, shared between its reader thread and the worker.
struct Gate
{
    probe: Box<dyn StreamProbe>,
    state: Mutex<GateState>,
    /// Notified whenever `state` changes.
    changed: Condvar,
}

#[derive(Default)]
struct GateState
{
    /// The reader may hold bytes taken from the stream whose event is not sent yet: set
    /// before a read, cleared after its event.
    busy: bool,
    /// The reader thread ended, or stopped using the probe: nothing more to settle.
    done: bool,
}

/// Clears [`GateState::busy`] when dropped, whichever way the read ended.
struct Busy<'a>(&'a Gate);

impl Drop for Busy<'_>
{
    fn drop(&mut self)
    {
        self.0.update(|state| state.busy = false);
    }
}

impl Gate
{
    fn lock(&self) -> MutexGuard<'_, GateState>
    {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut GateState))
    {
        change(&mut self.lock());
        self.changed.notify_all();
    }

    /// Wait until a read will not block, then mark the reader busy. `None` when the
    /// probe failed: the reader goes on without it and the stream is no longer settled.
    fn enter(&self, stream: OutputStream) -> Option<Busy<'_>>
    {
        if let Err(error) = self.probe.wait_readable() {
            tracing::warn!(
                "waiting for the program's {}: {error}; stops no longer wait for it",
                stream.as_str()
            );
            self.update(|state| state.done = true);
            return None;
        }
        self.update(|state| state.busy = true);
        Some(Busy(self))
    }

    /// Wait until the stream holds no unread byte and the reader holds none either, at
    /// most until `deadline` (`None`: no limit). Returns whether it settled.
    fn settle(&self, stream: OutputStream, deadline: Option<Instant>) -> bool
    {
        let mut state = self.lock();
        loop {
            if state.done {
                return true;
            }
            if !state.busy {
                match self.probe.unread() {
                    Ok(0) => return true,
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!("asking how much of the program's {} is unread: {error}", stream.as_str());
                        return true;
                    }
                }
            }
            state = match deadline {
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return false;
                    }
                    self.changed
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self.changed.wait(state).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

/// Failure from [`Readers::spawn`]: the OS error and every stream whose reader thread did
/// not start, so the caller can keep their read ends open.
pub(super) struct SpawnError
{
    pub(super) error: std::io::Error,
    pub(super) unspawned: Vec<CapturedStream>,
}

/// Clears the shared [`EventSender`] slot when dropped unless disarmed, so a failed or
/// panicked spawn cannot leave an already-started reader thread holding the event channel
/// open after the worker exits.
struct ClearPublishOnDrop<'a>(Option<&'a Mutex<Option<EventSender>>>);

impl ClearPublishOnDrop<'_>
{
    fn disarm(&mut self)
    {
        self.0 = None;
    }
}

impl Drop for ClearPublishOnDrop<'_>
{
    fn drop(&mut self)
    {
        if let Some(publish) = self.0.take() {
            publish.lock().unwrap_or_else(PoisonError::into_inner).take();
        }
    }
}

impl Readers
{
    /// Start a reader thread for each stream; they publish on `publish`.
    ///
    /// On failure, any reader thread that already started stops publishing (its
    /// [`EventSender`] is released so the event channel can disconnect when the worker
    /// exits) and keeps draining its stream until end of file. Every stream whose thread
    /// did not start is returned in [`SpawnError::unspawned`] so the caller can keep its
    /// read end open.
    pub(super) fn spawn(streams: [(OutputStream, CapturedStream); 2], publish: &EventSender) -> Result<Self, SpawnError>
    {
        Self::spawn_with(streams, publish, |stream, task| {
            std::thread::Builder::new()
                .name(format!("ferros-{}", stream.as_str()))
                .spawn(task)
                .map(|_| ())
        })
    }

    /// Like [`spawn`](Self::spawn), but injects an I/O failure when spawning the reader
    /// thread for `fail_stream`.
    #[cfg(any(test, feature = "test-util"))]
    pub(super) fn spawn_failing(
        streams: [(OutputStream, CapturedStream); 2],
        publish: &EventSender,
        fail_stream: OutputStream,
    ) -> Result<Self, SpawnError>
    {
        Self::spawn_with(streams, publish, |stream, task| {
            if stream == fail_stream {
                return Err(std::io::Error::other(format!(
                    "injected {} reader thread spawn failure",
                    stream.as_str()
                )));
            }
            std::thread::Builder::new()
                .name(format!("ferros-{}", stream.as_str()))
                .spawn(task)
                .map(|_| ())
        })
    }

    fn spawn_with<S>(
        streams: [(OutputStream, CapturedStream); 2],
        publish: &EventSender,
        mut spawn_thread: S,
    ) -> Result<Self, SpawnError>
    where
        S: FnMut(OutputStream, Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    {
        let (done, finished) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Some(publish.clone())));
        let mut guard = ClearPublishOnDrop(Some(&shared));
        let mut running = 0;
        let mut gates = Vec::new();
        let mut iter = streams.into_iter();
        while let Some((stream, captured)) = iter.next() {
            let done = done.clone();
            let publish = Arc::clone(&shared);
            // Hand the reader and probe to the thread only after spawn succeeds so a
            // failed spawn does not drop them and close the program's pipe read end.
            let (init_tx, init_rx) = mpsc::channel::<(Box<dyn Read + Send>, Option<Arc<Gate>>)>();
            let task: Box<dyn FnOnce() + Send> = Box::new(move || {
                let Ok((reader, thread_gate)) = init_rx.recv() else {
                    return;
                };
                // Read on whatever happens to the output, so the program's end of the
                // stream never loses its reader while the program may still write.
                pump(stream, reader, thread_gate.as_deref(), |output| {
                    if let Some(publish) = &*publish.lock().unwrap_or_else(PoisonError::into_inner) {
                        let _ = publish.send(ControllerEvent::Output(output));
                    }
                    true
                });
                if let Some(gate) = thread_gate {
                    gate.update(|state| state.done = true);
                }
                let _ = done.send(());
            });
            match spawn_thread(stream, task) {
                Ok(()) => {
                    let gate = captured.probe.map(|probe| {
                        Arc::new(Gate {
                            probe,
                            state: Mutex::new(GateState::default()),
                            changed: Condvar::new(),
                        })
                    });
                    let _ = init_tx.send((captured.reader, gate.clone()));
                    running += 1;
                    gates.extend(gate.map(|gate| (stream, gate)));
                }
                Err(error) => {
                    let mut unspawned = Vec::with_capacity(1 + iter.len());
                    unspawned.push(captured);
                    unspawned.extend(iter.map(|(_, stream)| stream));
                    return Err(SpawnError { error, unspawned });
                }
            }
        }
        guard.disarm();
        drop(guard);
        Ok(Self {
            finished,
            running,
            publish: shared,
            gates,
        })
    }

    /// Wait until every probed stream is settled: nothing unread in it, nothing read and
    /// not yet published. At most `timeout` in all. Called before a
    /// [`ControllerEvent::Stopped`], while the program is suspended.
    pub(super) fn settle(&self, timeout: Duration)
    {
        // A timeout too long to add to now (`Duration::MAX`) means no limit.
        let deadline = Instant::now().checked_add(timeout);
        for (stream, gate) in &self.gates {
            if !gate.settle(*stream, deadline) {
                tracing::warn!(
                    "the program's {} still had output {timeout:?} after the stop; it follows the stop",
                    stream.as_str()
                );
                return;
            }
        }
    }

    /// Wait until every reader reached end of file, at most `timeout`; a timeout too long
    /// to add to now (`Duration::MAX`) means no limit. Returns the readers still running
    /// then: they keep publishing until dropped, which abandons them.
    pub(super) fn drain(mut self, timeout: Duration) -> Option<Self>
    {
        let deadline = Instant::now().checked_add(timeout);
        while self.running > 0 {
            let finished = match deadline {
                Some(deadline) => self
                    .finished
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .map_err(|error| matches!(error, mpsc::RecvTimeoutError::Timeout)),
                None => self.finished.recv().map_err(|_| false),
            };
            match finished {
                Ok(()) => self.running -= 1,
                // Every reader thread is gone: none is left to wait for.
                Err(false) => return None,
                Err(true) => {
                    tracing::warn!(
                        "{} captured stream(s) still open {timeout:?} after the program ended; later output follows the \
                         exit until the next start",
                        self.running
                    );
                    return Some(self);
                }
            }
        }
        None
    }
}

impl Drop for Readers
{
    /// Abandon the readers: publish nothing more, without waiting for the streams, which
    /// a detached program or a descendant keeps open and may never close.
    fn drop(&mut self)
    {
        self.publish.lock().unwrap_or_else(PoisonError::into_inner).take();
    }
}

/// Write as much of `bytes` to `writer` as it takes without blocking; returns the count.
/// A full input queue ([`ErrorKind::WouldBlock`] or a zero-length write) ends the write
/// early; an interrupted write is retried.
pub(super) fn write_input(writer: &mut dyn Write, bytes: &[u8]) -> std::io::Result<usize>
{
    let mut written = 0;
    while written < bytes.len() {
        match writer.write(&bytes[written..]) {
            Ok(0) => break,
            Ok(count) => written += count,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(error) => {
                if written > 0 {
                    break;
                }
                return Err(error);
            }
        }
    }
    let _ = writer.flush();
    Ok(written)
}

/// Read `reader` to end of file, passing each chunk as an [`Output`] to `send` until it
/// returns `false`. A UTF-8 character split between reads is sent whole with the next one.
/// With a `gate`, each read waits until it will not block, and the reader is marked busy
/// from before the read until its chunk is sent. An incomplete character held between
/// reads does not count as busy: a stop does not wait for it.
fn pump(stream: OutputStream, mut reader: Box<dyn Read + Send>, gate: Option<&Gate>, mut send: impl FnMut(Output) -> bool)
{
    let mut buffer = vec![0; CHUNK];
    let mut pending = Vec::new();
    let mut gate = gate;
    loop {
        let busy = match gate.map(|gate| gate.enter(stream)) {
            Some(None) => {
                gate = None;
                None
            }
            entered => entered.flatten(),
        };
        let read = match reader.read(&mut buffer) {
            Ok(0) => 0,
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => {
                tracing::warn!("reading the program's {}: {error}", stream.as_str());
                0
            }
        };
        if read == 0 {
            // End of file: what is left is all there will be. Sent while still busy.
            if !pending.is_empty() {
                let text = String::from_utf8_lossy(&pending).into_owned();
                let _ = send(Output { stream, text });
            }
            drop(busy);
            return;
        }
        pending.extend_from_slice(&buffer[..read]);
        let text = take_text(&mut pending);
        if !text.is_empty() && !send(Output { stream, text }) {
            return;
        }
        drop(busy);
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
        pump(OutputStream::Stderr, Box::new(reader), None, |output| {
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

    /// A writer that takes at most `room` bytes, then reports a full queue.
    struct Room
    {
        taken: Vec<u8>,
        room: usize,
    }

    impl Write for Room
    {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize>
        {
            if self.room == 0 {
                return Err(ErrorKind::WouldBlock.into());
            }
            let count = bytes.len().min(self.room).min(2);
            self.taken.extend_from_slice(&bytes[..count]);
            self.room -= count;
            Ok(count)
        }

        fn flush(&mut self) -> std::io::Result<()>
        {
            Ok(())
        }
    }

    #[test]
    fn input_is_written_until_the_queue_is_full()
    {
        let mut writer = Room {
            taken: Vec::new(),
            room: 5,
        };
        assert_eq!(write_input(&mut writer, b"hello world").expect("write"), 5);
        assert_eq!(writer.taken, b"hello");
        assert_eq!(write_input(&mut writer, b"more").expect("full queue"), 0);
        let mut roomy = Room {
            taken: Vec::new(),
            room: 64,
        };
        assert_eq!(write_input(&mut roomy, b"line\n").expect("write"), 5);
        assert_eq!(roomy.taken, b"line\n");
    }

    #[test]
    fn stream_names_match_the_wire_protocols()
    {
        assert_eq!(OutputStream::Stdout.as_str(), "stdout");
        assert_eq!(OutputStream::Stderr.as_str(), "stderr");
    }
}
