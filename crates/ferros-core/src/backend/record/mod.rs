//! Recording [`Backend`] wrapper that writes every call and [`StopEvent`] to JSONL.
//!
//! [`RecordingBackend`] wraps any `B: Backend`, forwards every trait method unchanged,
//! and appends one JSON line per call to an [`io::Write`] sink (a file or an in-memory
//! buffer). Each line is flushed immediately so traces stay intact even if a process
//! panics or aborts mid-run.
//!
//! The first line of every trace is a [`TraceLine::Header`] carrying
//! [`TRACE_FORMAT_VERSION`] and the backend's initial architecture. Every subsequent line
//! is a [`TraceLine::Call`] with a zero-based sequence number, the method and arguments,
//! and the `Ok` or `Err` result returned by the inner backend.
//!
//! [`ReplayBackend`] reads such a trace back and drives the engine
//! from it on any machine, failing with a [`ReplayDivergence`] at the first call the
//! trace does not have (see [`replay`]).

pub mod replay;
pub mod schema;

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub use self::replay::{CallSummary, ReplayBackend, ReplayDivergence, ReplayError, ReplayHandle, Trace};
pub use self::schema::{
    BackendCall, BackendOutcome, TRACE_FORMAT_VERSION, TraceArch, TraceArchitecture, TraceBackendError, TraceBuildIdentity,
    TraceDetachMode, TraceDuration, TraceEnvironment, TraceFaultCause, TraceFaultKind, TraceFloatingPointState, TraceHeader,
    TraceImageLoadNotifier, TraceImageRole, TraceLaunchSpec, TraceLine, TraceLoadedImage, TraceMemoryRegion,
    TraceProcessGroup, TraceRecord, TraceRegisters, TraceResult, TraceResumeRequest, TraceStdioSpec, TraceStopEvent,
    TraceThreadAction, TraceUndefinedReturnAddress, TraceWatchAccess, TraceWatchpoint, decode_hex, encode_hex,
};
use crate::arch::Arch;
use crate::backend::{
    Backend, BackendResult, DetachMode, HardwareWatchpoint, ImageLoadNotifier, LaunchSpec, LoadedImage, ResumeRequest,
    StopEvent,
};
use crate::types::{Address, Architecture, MemoryRegion, ProcessId, Registers, ThreadId};

struct TraceSink
{
    writer: BufWriter<Box<dyn Write + Send>>,
    seq: u64,
    write_error: Option<String>,
}

impl TraceSink
{
    fn new(writer: Box<dyn Write + Send>) -> Self
    {
        Self {
            writer: BufWriter::new(writer),
            seq: 0,
            write_error: None,
        }
    }

    fn write_header(&mut self, architecture: Architecture) -> io::Result<()>
    {
        let line = TraceLine::Header(TraceHeader {
            version: TRACE_FORMAT_VERSION,
            architecture: architecture.into(),
        });
        serde_json::to_writer(&mut self.writer, &line).map_err(io::Error::other)?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()
    }

    fn record(&mut self, call: BackendCall, result: TraceResult)
    {
        let seq = self.seq;
        self.seq = self.seq.saturating_add(1);
        let line = TraceLine::Call(Box::new(TraceRecord { seq, call, result }));
        if let Err(err) = self.write_line(&line)
            && self.write_error.is_none()
        {
            tracing::warn!(seq, error = %err, "backend trace write failed");
            self.write_error = Some(err.to_string());
        }
    }

    fn write_line(&mut self, line: &TraceLine) -> io::Result<()>
    {
        serde_json::to_writer(&mut self.writer, line).map_err(io::Error::other)?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()
    }
}

/// [`Backend`] wrapper that records every call, argument, return value, error, and
/// [`StopEvent`] as versioned JSONL.
///
/// The wrapper is a passive observer: if writing to the trace sink fails after
/// construction, the first I/O error is logged and stored (inspectable via
/// [`write_error`](Self::write_error)), while the inner backend's return value is
/// returned unmodified.
pub struct RecordingBackend<B>
{
    inner: B,
    sink: Mutex<TraceSink>,
}

impl<B: std::fmt::Debug> std::fmt::Debug for RecordingBackend<B>
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        // The sink holds a writer and its buffer: show only where it is.
        let sink = self.sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        f.debug_struct("RecordingBackend")
            .field("inner", &self.inner)
            .field("records_written", &sink.seq)
            .field("write_error", &sink.write_error)
            .finish()
    }
}

impl<B: Backend> RecordingBackend<B>
{
    /// Wrap `inner` and write the JSONL trace header to `writer`.
    ///
    /// # Errors
    ///
    /// Returns an [`io::Error`] if writing or flushing the header line fails.
    pub fn new(inner: B, writer: impl Write + Send + 'static) -> io::Result<Self>
    {
        let architecture = inner.architecture();
        let mut sink = TraceSink::new(Box::new(writer));
        sink.write_header(architecture)?;
        Ok(Self {
            inner,
            sink: Mutex::new(sink),
        })
    }

    /// Wrap `inner` and write the JSONL trace to a newly created file at `path`.
    ///
    /// # Errors
    ///
    /// Returns an [`io::Error`] if `path` cannot be created or the header cannot be written.
    pub fn to_file(inner: B, path: impl AsRef<Path>) -> io::Result<Self>
    {
        let file = File::create(path)?;
        Self::new(inner, file)
    }
}

impl<B> RecordingBackend<B>
{
    fn lock_sink(&self) -> MutexGuard<'_, TraceSink>
    {
        self.sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn record_call(&self, call: BackendCall, result: TraceResult)
    {
        self.lock_sink().record(call, result);
    }

    /// Number of [`Backend`] calls recorded so far (excluding the header line).
    #[must_use]
    pub fn call_count(&self) -> u64
    {
        self.lock_sink().seq
    }

    /// Flush the underlying trace writer.
    ///
    /// # Errors
    ///
    /// Returns an [`io::Error`] if flushing fails.
    pub fn flush(&self) -> io::Result<()>
    {
        self.lock_sink().writer.flush()
    }

    /// The first I/O or serialization error encountered while recording calls, if any.
    #[must_use]
    pub fn write_error(&self) -> Option<String>
    {
        self.lock_sink().write_error.clone()
    }

    /// Borrow the wrapped backend.
    #[must_use]
    pub const fn inner(&self) -> &B
    {
        &self.inner
    }

    /// Mutably borrow the wrapped backend. Calls made directly on the returned reference
    /// bypass recording.
    pub const fn inner_mut(&mut self) -> &mut B
    {
        &mut self.inner
    }

    /// Unwrap the inner backend after flushing any buffered trace output.
    #[must_use]
    pub fn into_inner(self) -> B
    {
        let _ = self.flush();
        self.inner
    }
}

impl<B: Backend> Backend for RecordingBackend<B>
{
    fn launch(&mut self, spec: &LaunchSpec) -> BackendResult<ProcessId>
    {
        let call = BackendCall::Launch {
            spec: TraceLaunchSpec::from(spec),
        };
        let result = self.inner.launch(spec);
        let trace_result = match &result {
            Ok(pid) => TraceResult::Ok(BackendOutcome::ProcessId(schema::process_id_raw(*pid))),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(call, trace_result);
        result
    }

    fn attach(&mut self, pid: ProcessId) -> BackendResult<()>
    {
        let call = BackendCall::Attach {
            pid: schema::process_id_raw(pid),
        };
        let result = self.inner.attach(pid);
        let trace_result = match &result {
            Ok(()) => TraceResult::Ok(BackendOutcome::Unit),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(call, trace_result);
        result
    }

    fn detach(&mut self, mode: DetachMode) -> BackendResult<()>
    {
        let call = BackendCall::Detach { mode: mode.into() };
        let result = self.inner.detach(mode);
        let trace_result = match &result {
            Ok(()) => TraceResult::Ok(BackendOutcome::Unit),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(call, trace_result);
        result
    }

    fn hold_attached_on_drop(&mut self)
    {
        self.inner.hold_attached_on_drop();
        self.record_call(BackendCall::HoldAttachedOnDrop, TraceResult::Ok(BackendOutcome::Unit));
    }

    fn kill(&mut self) -> BackendResult<()>
    {
        let result = self.inner.kill();
        let trace_result = match &result {
            Ok(()) => TraceResult::Ok(BackendOutcome::Unit),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(BackendCall::Kill, trace_result);
        result
    }

    fn wait(&mut self, timeout: Option<Duration>) -> BackendResult<Option<StopEvent>>
    {
        let call = BackendCall::Wait {
            timeout: timeout.map(TraceDuration::from),
        };
        let result = self.inner.wait(timeout);
        let trace_result = match &result {
            Ok(event) => TraceResult::Ok(BackendOutcome::StopEvent(event.as_ref().map(TraceStopEvent::from))),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(call, trace_result);
        result
    }

    fn resume(&mut self, request: &ResumeRequest) -> BackendResult<()>
    {
        let call = BackendCall::Resume {
            request: TraceResumeRequest::from(request),
        };
        let result = self.inner.resume(request);
        let trace_result = match &result {
            Ok(()) => TraceResult::Ok(BackendOutcome::Unit),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(call, trace_result);
        result
    }

    fn interrupt(&mut self) -> BackendResult<()>
    {
        let result = self.inner.interrupt();
        let trace_result = match &result {
            Ok(()) => TraceResult::Ok(BackendOutcome::Unit),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(BackendCall::Interrupt, trace_result);
        result
    }

    fn threads(&mut self) -> BackendResult<Vec<ThreadId>>
    {
        let result = self.inner.threads();
        let trace_result = match &result {
            Ok(threads) => TraceResult::Ok(BackendOutcome::Threads(threads.iter().copied().map(ThreadId::raw).collect())),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(BackendCall::Threads, trace_result);
        result
    }

    fn thread_name(&mut self, thread: ThreadId) -> BackendResult<Option<String>>
    {
        let result = self.inner.thread_name(thread);
        let trace_result = match &result {
            Ok(name) => TraceResult::Ok(BackendOutcome::ThreadName(name.clone())),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(BackendCall::ThreadName { thread: thread.raw() }, trace_result);
        result
    }

    fn pending_stops(&mut self) -> BackendResult<Vec<StopEvent>>
    {
        let result = self.inner.pending_stops();
        let trace_result = match &result {
            Ok(events) => TraceResult::Ok(BackendOutcome::PendingStops(
                events.iter().map(TraceStopEvent::from).collect(),
            )),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(BackendCall::PendingStops, trace_result);
        result
    }

    fn read_registers(&mut self, thread: ThreadId) -> BackendResult<Registers>
    {
        let call = BackendCall::ReadRegisters { thread: thread.raw() };
        let result = self.inner.read_registers(thread);
        let trace_result = match &result {
            Ok(regs) => TraceResult::Ok(BackendOutcome::Registers(TraceRegisters::from(regs))),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(call, trace_result);
        result
    }

    fn write_registers(&mut self, thread: ThreadId, registers: &Registers) -> BackendResult<()>
    {
        let call = BackendCall::WriteRegisters {
            thread: thread.raw(),
            registers: TraceRegisters::from(registers),
        };
        let result = self.inner.write_registers(thread, registers);
        let trace_result = match &result {
            Ok(()) => TraceResult::Ok(BackendOutcome::Unit),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(call, trace_result);
        result
    }

    fn read_memory(&mut self, address: Address, len: usize) -> BackendResult<Vec<u8>>
    {
        let call = BackendCall::ReadMemory {
            address: address.value(),
            len,
        };
        let result = self.inner.read_memory(address, len);
        let trace_result = match &result {
            Ok(bytes) => TraceResult::Ok(BackendOutcome::Bytes(encode_hex(bytes))),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(call, trace_result);
        result
    }

    fn write_memory(&mut self, address: Address, data: &[u8]) -> BackendResult<()>
    {
        let call = BackendCall::WriteMemory {
            address: address.value(),
            data: encode_hex(data),
        };
        let result = self.inner.write_memory(address, data);
        let trace_result = match &result {
            Ok(()) => TraceResult::Ok(BackendOutcome::Unit),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(call, trace_result);
        result
    }

    fn memory_regions(&mut self) -> BackendResult<Vec<MemoryRegion>>
    {
        let result = self.inner.memory_regions();
        let trace_result = match &result {
            Ok(regions) => TraceResult::Ok(BackendOutcome::MemoryRegions(
                regions.iter().map(TraceMemoryRegion::from).collect(),
            )),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(BackendCall::MemoryRegions, trace_result);
        result
    }

    fn images(&mut self) -> BackendResult<Vec<LoadedImage>>
    {
        let result = self.inner.images();
        let trace_result = match &result {
            Ok(images) => TraceResult::Ok(BackendOutcome::Images(images.iter().map(TraceLoadedImage::from).collect())),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(BackendCall::Images, trace_result);
        result
    }

    fn image_load_notifier(&mut self) -> BackendResult<Option<ImageLoadNotifier>>
    {
        let result = self.inner.image_load_notifier();
        let trace_result = match &result {
            Ok(notifier) => TraceResult::Ok(BackendOutcome::ImageLoadNotifier(notifier.map(TraceImageLoadNotifier::from))),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(BackendCall::ImageLoadNotifier, trace_result);
        result
    }

    fn watchpoint_slots(&mut self) -> BackendResult<usize>
    {
        let result = self.inner.watchpoint_slots();
        let trace_result = match &result {
            Ok(slots) => TraceResult::Ok(BackendOutcome::WatchpointSlots(*slots)),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(BackendCall::WatchpointSlots, trace_result);
        result
    }

    fn set_watchpoints(&mut self, watchpoints: &[HardwareWatchpoint]) -> BackendResult<()>
    {
        let call = BackendCall::SetWatchpoints {
            watchpoints: watchpoints.iter().map(TraceWatchpoint::from).collect(),
        };
        let result = self.inner.set_watchpoints(watchpoints);
        let trace_result = match &result {
            Ok(()) => TraceResult::Ok(BackendOutcome::Unit),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(call, trace_result);
        result
    }

    fn hardware_breakpoint_slots(&mut self) -> BackendResult<usize>
    {
        let result = self.inner.hardware_breakpoint_slots();
        let trace_result = match &result {
            Ok(slots) => TraceResult::Ok(BackendOutcome::HardwareBreakpointSlots(*slots)),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(BackendCall::HardwareBreakpointSlots, trace_result);
        result
    }

    fn set_hardware_breakpoints(&mut self, addresses: &[Address]) -> BackendResult<()>
    {
        let call = BackendCall::SetHardwareBreakpoints {
            addresses: addresses.iter().map(|address| address.value()).collect(),
        };
        let result = self.inner.set_hardware_breakpoints(addresses);
        let trace_result = match &result {
            Ok(()) => TraceResult::Ok(BackendOutcome::Unit),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(call, trace_result);
        result
    }

    fn architecture(&self) -> Architecture
    {
        let arch = self.inner.architecture();
        self.record_call(
            BackendCall::Architecture,
            TraceResult::Ok(BackendOutcome::Architecture(arch.into())),
        );
        arch
    }

    fn arch(&self) -> BackendResult<Arc<dyn Arch>>
    {
        let result = self.inner.arch();
        let trace_result = match &result {
            Ok(arch) => TraceResult::Ok(BackendOutcome::Arch(TraceArch::from_arch(arch.as_ref()))),
            Err(err) => TraceResult::Err(err.into()),
        };
        self.record_call(BackendCall::Arch, trace_result);
        result
    }
}

#[cfg(test)]
mod tests
{
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::arch::Arm64;
    use crate::backend::mock::{MockBackend, MockStop};
    use crate::backend::{BackendError, FaultKind, ImageRole, ProcessGroup, StdioSpec};
    use crate::types::{BuildId, BuildIdentity, FloatingPointState, VectorRegisterValue};

    #[derive(Clone, Default)]
    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl SharedBuffer
    {
        fn contents(&self) -> String
        {
            let guard = self.0.lock().expect("lock buffer");
            String::from_utf8(guard.clone()).expect("trace is valid utf-8")
        }
    }

    impl Write for SharedBuffer
    {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize>
        {
            self.0.lock().expect("lock buffer").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()>
        {
            Ok(())
        }
    }

    struct FailingWriter;

    impl Write for FailingWriter
    {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize>
        {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "sink closed"))
        }

        fn flush(&mut self) -> io::Result<()>
        {
            Ok(())
        }
    }

    struct FailAfterHeader
    {
        header_done: bool,
    }

    impl Write for FailAfterHeader
    {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize>
        {
            if !self.header_done {
                if buf.contains(&b'\n') {
                    self.header_done = true;
                }
                return Ok(buf.len());
            }
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "disk full"))
        }

        fn flush(&mut self) -> io::Result<()>
        {
            Ok(())
        }
    }

    fn parse_lines(text: &str) -> Vec<TraceLine>
    {
        text.lines()
            .map(|line| serde_json::from_str::<TraceLine>(line).expect("parse trace line"))
            .collect()
    }

    #[test]
    fn records_header_and_every_backend_call_in_order()
    {
        let thread = ThreadId::new(7);
        let mut regs = Registers::new().with_arch(Architecture::Arm64);
        regs.pc = Address::new(0x1000_0000);
        regs.sp = Address::new(0x1_6fff_f000);
        regs.fp = Address::new(0x1_6fff_f010);
        regs.general = vec![0xAA; 31];
        regs.status = 0x6000_0000;
        regs.vector = vec![VectorRegisterValue::from_u128(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10)];
        regs.floating = FloatingPointState {
            fpsr: Some(1),
            fpcr: Some(2),
            mxcsr: None,
        };
        let mock = MockBackend::new()
            .with_thread(thread, regs.clone())
            .with_region(Address::new(0x1000_0000), "r-x", vec![0x00, 0x00, 0x20, 0xD4])
            .with_image(LoadedImage {
                path: "/bin/demo".into(),
                load_address: Address::new(0x1000_0000),
                build_id: BuildIdentity::Known(BuildId::from([0x11; 16])),
                role: ImageRole::MainExecutable,
            })
            .with_image_load_notifier(ImageLoadNotifier::Notifier(Address::new(0x2000_0000)));
        mock.script(MockStop::new(StopEvent::Breakpoint {
            thread,
            pc: Address::new(0x1000_0004),
        }));
        mock.script_wins_over_interrupt();

        let buffer = SharedBuffer::default();
        let mut rec = RecordingBackend::new(mock, buffer.clone()).expect("create recorder");

        let spec = LaunchSpec::new("/bin/demo")
            .arg("--flag")
            .env("K", "V")
            .cwd("/tmp")
            .process_group(ProcessGroup::New)
            .stdin(StdioSpec::Null)
            .stdout(StdioSpec::Path("/tmp/out".into()))
            .stderr(StdioSpec::Descriptor(2));

        let pid = rec.launch(&spec).expect("launch");
        assert_eq!(rec.architecture(), Architecture::Arm64);
        assert_eq!(rec.arch().expect("arch").architecture(), Architecture::Arm64);
        assert_eq!(rec.threads().expect("threads"), vec![thread]);
        let read_regs = rec.read_registers(thread).expect("read_registers");
        assert_eq!(read_regs.pc, regs.pc);
        rec.write_registers(thread, &regs).expect("write_registers");
        let mem = rec.read_memory(Address::new(0x1000_0000), 4).expect("read_memory");
        assert_eq!(mem, vec![0x00, 0x00, 0x20, 0xD4]);
        rec.write_memory(Address::new(0x1000_0000), &[0x1f, 0x20, 0x03, 0xd5])
            .expect("write_memory");
        assert_eq!(rec.memory_regions().expect("memory_regions").len(), 1);
        assert_eq!(rec.images().expect("images").len(), 1);
        assert_eq!(
            rec.image_load_notifier().expect("image_load_notifier"),
            Some(ImageLoadNotifier::Notifier(Address::new(0x2000_0000)))
        );
        rec.resume(&ResumeRequest::step(thread)).expect("resume");
        rec.interrupt().expect("interrupt");
        let stop = rec.wait(Some(Duration::from_millis(50))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })));
        rec.hold_attached_on_drop();
        rec.detach(DetachMode::LeaveSuspended).expect("detach");
        rec.attach(pid).expect("attach");
        rec.kill().expect("kill");
        // Record an error outcome too (threads with no process -> InvalidState).
        assert!(matches!(rec.threads(), Err(BackendError::InvalidState(_))));

        assert_eq!(rec.write_error(), None);
        assert_eq!(rec.call_count(), 19);

        let lines = parse_lines(&buffer.contents());
        assert_eq!(lines.len(), 20, "1 header + 19 call records");
        assert_eq!(
            lines[0],
            TraceLine::Header(TraceHeader {
                version: TRACE_FORMAT_VERSION,
                architecture: TraceArchitecture::Arm64,
            })
        );
        for (idx, line) in lines[1..].iter().enumerate() {
            match line {
                TraceLine::Call(record) => assert_eq!(record.seq, idx as u64),
                TraceLine::Header(_) => panic!("unexpected second header at {idx}"),
            }
        }
        // Verify the final error record.
        let TraceLine::Call(last) = &lines[19] else {
            panic!("expected call record");
        };
        assert_eq!(last.call, BackendCall::Threads);
        assert!(matches!(
            last.result,
            TraceResult::Err(TraceBackendError::InvalidState { .. })
        ));
    }

    #[test]
    fn new_fails_when_header_cannot_be_written()
    {
        let err = RecordingBackend::new(MockBackend::new(), FailingWriter).expect_err("header write must fail");
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn write_failure_after_header_does_not_perturb_backend_results()
    {
        let mut rec = RecordingBackend::new(MockBackend::new(), FailAfterHeader { header_done: false })
            .expect("header write succeeds");
        let pid = rec
            .launch(&LaunchSpec::new("/bin/true"))
            .expect("inner launch still succeeds");
        assert_eq!(pid, ProcessId::new(1));
        assert!(rec.write_error().is_some(), "write error should be recorded");
        assert_eq!(rec.call_count(), 1);
    }

    #[test]
    fn schema_round_trips_stop_events_errors_registers_and_arch()
    {
        let events = vec![
            StopEvent::Breakpoint {
                thread: ThreadId::new(1),
                pc: Address::new(0x1000),
            },
            StopEvent::Panic {
                thread: ThreadId::new(2),
                pc: Address::new(0x2000),
                message: Some("boom".into()),
            },
            StopEvent::ErrorPropagated {
                thread: ThreadId::new(2),
                pc: Address::new(0x2000),
                error: Some("NotFound".into()),
            },
            StopEvent::SingleStep {
                thread: ThreadId::new(3),
            },
            StopEvent::Signal {
                thread: ThreadId::new(4),
                signal: 11,
            },
            StopEvent::Fault {
                thread: ThreadId::new(5),
                kind: FaultKind::MemoryAccess,
                detail: "bad access".into(),
                address: None,
                cause: None,
                stack_overflow: false,
            },
            StopEvent::Fault {
                thread: ThreadId::new(5),
                kind: FaultKind::MemoryAccess,
                detail: "bad access".into(),
                address: Some(Address::new(0x4000)),
                cause: Some(crate::backend::FaultCause::NotPermitted),
                stack_overflow: true,
            },
            StopEvent::Interrupted {
                thread: Some(ThreadId::new(6)),
            },
            StopEvent::Exec {
                thread: ThreadId::new(9),
                program: Some("/bin/new".into()),
            },
            StopEvent::Exited { code: 42 },
            StopEvent::Killed {
                signal: 5,
                detail: Some("why".into()),
            },
            StopEvent::killed(9),
            StopEvent::Other {
                thread: None,
                reason: "custom".into(),
            },
        ];
        for event in events {
            let trace = TraceStopEvent::from(&event);
            let json = serde_json::to_string(&trace).expect("serialize stop");
            let parsed: TraceStopEvent = serde_json::from_str(&json).expect("deserialize stop");
            assert_eq!(StopEvent::from(parsed), event);
        }

        let errors = vec![
            BackendError::NotFound("a".into()),
            BackendError::PermissionDenied("b".into()),
            BackendError::InvalidState("c".into()),
            BackendError::StopPending,
            BackendError::Unsupported("d".into()),
            BackendError::DetachCleanup("e".into()),
            BackendError::KillCleanup("f".into()),
            BackendError::Os {
                code: -1,
                message: "g".into(),
            },
        ];
        for err in errors {
            let trace = TraceBackendError::from(&err);
            let json = serde_json::to_string(&trace).expect("serialize error");
            let parsed: TraceBackendError = serde_json::from_str(&json).expect("deserialize error");
            assert_eq!(BackendError::from(parsed), err);
        }

        let arm64 = Arm64::with_addressable_bits(48)
            .expect("valid bits")
            .with_undefined_return_address(crate::arch::UndefinedReturnAddress::EndOfStack);
        let trace_arch = TraceArch::from_arch(&arm64);
        assert_eq!(trace_arch.addressable_bits, Some(48));
        assert_eq!(trace_arch.undefined_return_address, TraceUndefinedReturnAddress::EndOfStack);
        let rebuilt = trace_arch.to_arch().expect("rebuild arm64");
        assert_eq!(rebuilt.architecture(), Architecture::Arm64);
        assert_eq!(
            rebuilt.undefined_return_address(),
            crate::arch::UndefinedReturnAddress::EndOfStack
        );
        assert_eq!(
            rebuilt.strip_pointer_auth(Address::new(u64::MAX)),
            Address::new((1u64 << 48) - 1)
        );

        assert_eq!(
            decode_hex(&encode_hex(&[0x00, 0xab, 0xff])).expect("hex"),
            vec![0x00, 0xab, 0xff]
        );
        assert!(decode_hex("abc").is_err());
        assert!(decode_hex("zz").is_err());
    }
}
