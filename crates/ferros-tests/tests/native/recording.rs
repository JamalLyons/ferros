//! Native integration tests for [`RecordingBackend`] and `FERROS_RECORD_TRACE` (issue #642).
#![cfg(target_os = "macos")]

use std::fs;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ferros_core::backend::record::{
    BackendCall, BackendOutcome, RecordingBackend, TRACE_FORMAT_VERSION, TraceArchitecture, TraceHeader, TraceLine,
    TraceResult, TraceStopEvent,
};
use ferros_core::backend::{
    Backend, BackendResult, DetachMode, ImageLoadNotifier, LaunchSpec, LoadedImage, ResumeRequest, StdioSpec, StopEvent,
};
use ferros_core::spi::Arch;
use ferros_core::{Address, Architecture, BreakpointLocation, MemoryRegion, ProcessId, Registers, Session, ThreadId};
use ferros_macos::{MacOSBackend, MacOSRuntime, MachOFormat};
use ferros_tests::{fixture, harness, transcript};

const TIMEOUT: Duration = Duration::from_secs(5);

/// Thin [`Backend`] wrapper that counts every trait method call forwarded to `inner`.
struct CountingBackend<B>
{
    inner: B,
    calls: Arc<AtomicU64>,
}

impl<B> CountingBackend<B>
{
    fn new(inner: B, calls: Arc<AtomicU64>) -> Self
    {
        Self { inner, calls }
    }

    fn count(&self)
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

impl<B: Backend> Backend for CountingBackend<B>
{
    fn launch(&mut self, spec: &LaunchSpec) -> BackendResult<ProcessId>
    {
        self.count();
        self.inner.launch(spec)
    }

    fn attach(&mut self, pid: ProcessId) -> BackendResult<()>
    {
        self.count();
        self.inner.attach(pid)
    }

    fn detach(&mut self, mode: DetachMode) -> BackendResult<()>
    {
        self.count();
        self.inner.detach(mode)
    }

    fn hold_attached_on_drop(&mut self)
    {
        self.count();
        self.inner.hold_attached_on_drop();
    }

    fn kill(&mut self) -> BackendResult<()>
    {
        self.count();
        self.inner.kill()
    }

    fn wait(&mut self, timeout: Option<Duration>) -> BackendResult<Option<StopEvent>>
    {
        self.count();
        self.inner.wait(timeout)
    }

    fn resume(&mut self, request: &ResumeRequest) -> BackendResult<()>
    {
        self.count();
        self.inner.resume(request)
    }

    fn interrupt(&mut self) -> BackendResult<()>
    {
        self.count();
        self.inner.interrupt()
    }

    fn threads(&mut self) -> BackendResult<Vec<ThreadId>>
    {
        self.count();
        self.inner.threads()
    }

    fn read_registers(&mut self, thread: ThreadId) -> BackendResult<Registers>
    {
        self.count();
        self.inner.read_registers(thread)
    }

    fn write_registers(&mut self, thread: ThreadId, registers: &Registers) -> BackendResult<()>
    {
        self.count();
        self.inner.write_registers(thread, registers)
    }

    fn read_memory(&mut self, address: Address, len: usize) -> BackendResult<Vec<u8>>
    {
        self.count();
        self.inner.read_memory(address, len)
    }

    fn write_memory(&mut self, address: Address, data: &[u8]) -> BackendResult<()>
    {
        self.count();
        self.inner.write_memory(address, data)
    }

    fn memory_regions(&mut self) -> BackendResult<Vec<MemoryRegion>>
    {
        self.count();
        self.inner.memory_regions()
    }

    fn images(&mut self) -> BackendResult<Vec<LoadedImage>>
    {
        self.count();
        self.inner.images()
    }

    fn image_load_notifier(&mut self) -> BackendResult<Option<ImageLoadNotifier>>
    {
        self.count();
        self.inner.image_load_notifier()
    }

    fn architecture(&self) -> Architecture
    {
        self.count();
        self.inner.architecture()
    }

    fn arch(&self) -> BackendResult<Arc<dyn Arch>>
    {
        self.count();
        self.inner.arch()
    }
}

fn parse_trace(path: &std::path::Path) -> (TraceHeader, Vec<ferros_core::backend::record::TraceRecord>)
{
    let raw = fs::read_to_string(path).unwrap_or_else(|err| panic!("read trace {}: {err}", path.display()));
    let mut lines = raw.lines();
    let header_line = lines.next().expect("trace must contain header line");
    let header = match serde_json::from_str::<TraceLine>(header_line).expect("parse trace header") {
        TraceLine::Header(header) => header,
        TraceLine::Call(other) => panic!("expected trace header on line 1, got call {other:?}"),
    };
    let mut records = Vec::new();
    for (idx, line) in lines.enumerate() {
        match serde_json::from_str::<TraceLine>(line)
            .unwrap_or_else(|err| panic!("parse trace call line {}: {err}", idx + 2))
        {
            TraceLine::Call(record) => records.push(*record),
            TraceLine::Header(other) => panic!("unexpected second header on line {}: {other:?}", idx + 2),
        }
    }
    (header, records)
}

#[test]
fn recording_native_stepping_matches_backend_call_count()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let tag = t.tag();
        let (_file, trace_path) = t.scratch_file("stepping-trace", ".jsonl");

        let backend_calls = Arc::new(AtomicU64::new(0));
        let macos = MacOSBackend::new().expect("create MacOSBackend");
        let counting = CountingBackend::new(macos, Arc::clone(&backend_calls));
        let recording = RecordingBackend::to_file(counting, &trace_path).expect("create RecordingBackend");
        // Constructing RecordingBackend reads `inner.architecture()` once for the header;
        // reset the counter so it reflects only Session's backend calls.
        backend_calls.store(0, Ordering::SeqCst);

        let mut session = Session::new(Box::new(recording), MachOFormat::shared()).with_runtime(MacOSRuntime::shared());

        let spec = LaunchSpec::new(fixture.path())
            .arg(tag.as_str())
            .stdin(StdioSpec::Null)
            .stdout(StdioSpec::Null)
            .stderr(StdioSpec::Null);
        session.launch(&spec).expect("launch nested_calls");

        let bp = session
            .set_breakpoint(BreakpointLocation::Line {
                file: format!("{}.rs", fixture.name()),
                line: fixture.marker_line("in_b"),
            })
            .expect("set breakpoint at in_b");
        session.resume().expect("continue to in_b");
        let stop = session
            .wait(Some(TIMEOUT))
            .expect("wait for breakpoint")
            .expect("breakpoint stop within timeout");
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
        session.delete_breakpoint(bp).expect("delete breakpoint");

        let thread = session.selected_thread().expect("selected thread");
        session.step_over().expect("step_over");
        let step_stop = session
            .wait(Some(TIMEOUT))
            .expect("wait for step")
            .expect("step stop within timeout");
        assert_eq!(step_stop, StopEvent::SingleStep { thread });

        let pc = session.read_registers().expect("read_registers").pc;
        let line = session
            .source_position(pc)
            .expect("source_position")
            .line
            .expect("source line");
        assert_eq!(line, fixture.marker_line("call_c"));

        session.kill().expect("kill debuggee");
        drop(session);

        let expected_calls = backend_calls.load(Ordering::SeqCst);
        let (header, records) = parse_trace(&trace_path);

        assert_eq!(header.version, TRACE_FORMAT_VERSION);
        assert_eq!(header.architecture, TraceArchitecture::Arm64);
        assert_eq!(
            records.len() as u64,
            expected_calls,
            "recorded call count must match Session's backend calls"
        );
        for (idx, record) in records.iter().enumerate() {
            assert_eq!(record.seq, idx as u64, "sequence numbers must be contiguous");
        }

        assert!(
            records.iter().any(|r| matches!(r.call, BackendCall::Launch { .. })),
            "trace should record launch"
        );
        assert!(
            records.iter().any(|r| matches!(r.call, BackendCall::Images)),
            "trace should record images"
        );
        assert!(
            records.iter().any(|r| matches!(r.call, BackendCall::WriteMemory { .. })),
            "trace should record write_memory for breakpoints"
        );
        assert!(
            records.iter().any(|r| matches!(r.call, BackendCall::ReadRegisters { .. })),
            "trace should record read_registers"
        );
        assert!(
            records.iter().any(|r| matches!(
                r.result,
                TraceResult::Ok(BackendOutcome::StopEvent(Some(TraceStopEvent::Breakpoint { .. })))
            )),
            "trace should record the breakpoint stop"
        );
        assert!(
            records.iter().any(|r| matches!(
                r.result,
                TraceResult::Ok(BackendOutcome::StopEvent(Some(TraceStopEvent::SingleStep { .. })))
            )),
            "trace should record the single-step stop"
        );
        assert!(
            records.iter().any(|r| matches!(r.call, BackendCall::Kill)),
            "trace should record kill"
        );
    });
}

#[test]
fn ferros_cli_honors_record_trace_env()
{
    harness::run(|t| {
        const ARGS: &[&str] = &["launch", "--command", "continue", "--command", "quit"];
        let fixture = fixture!("hello");
        let tag = t.tag();
        let (_file, trace_path) = t.scratch_file("cli-trace", ".jsonl");

        let output = Command::new(transcript::ferros_bin())
            .env("FERROS_RECORD_TRACE", &trace_path)
            .args(ARGS)
            .arg(fixture.path())
            .arg("--")
            .arg(tag.as_str())
            .stdin(Stdio::null())
            .output()
            .expect("run ferros launch");

        assert!(
            output.status.success(),
            "ferros exited with {:?}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );

        let (header, records) = parse_trace(&trace_path);
        assert_eq!(header.version, TRACE_FORMAT_VERSION);
        assert_eq!(header.architecture, TraceArchitecture::Arm64);
        assert!(!records.is_empty(), "CLI trace should record backend calls");
        assert!(
            records.iter().any(|r| matches!(r.call, BackendCall::Launch { .. })),
            "CLI trace should record launch"
        );
        assert!(
            records.iter().any(|r| matches!(
                r.result,
                TraceResult::Ok(BackendOutcome::StopEvent(Some(TraceStopEvent::Exited { code: 0 })))
            )),
            "CLI trace should record target exit"
        );
    });
}
