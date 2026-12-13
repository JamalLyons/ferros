//! Unit tests of the recording and replay backends.

use std::io::{Cursor, Write};
use std::sync::{Arc, Mutex};

use super::*;
use crate::backend::mock::{MockBackend, MockStop, arm64_registers};
use crate::backend::record::RecordingBackend;

const THREAD: ThreadId = ThreadId::new(1);
const CODE: Address = Address::new(0x1_0000_0000);

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Write for Buffer
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize>
    {
        self.0.lock().expect("buffer").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()>
    {
        Ok(())
    }
}

fn mock() -> MockBackend
{
    let mut registers = arm64_registers();
    registers.pc = CODE;
    let mock = MockBackend::new()
        .with_thread(THREAD, registers)
        .with_region(CODE, "r-x", vec![0x1F; 16]);
    mock.script(MockStop::new(StopEvent::Breakpoint {
        thread: THREAD,
        pc: CODE,
    }));
    mock.script(MockStop::new(StopEvent::Exited { code: 3 }));
    mock
}

/// The calls an engine might make; returns every observable result.
fn drive(backend: &mut dyn Backend) -> Vec<String>
{
    let mut out = Vec::new();
    out.push(format!("{:?}", backend.launch(&LaunchSpec::new("/bin/prog"))));
    out.push(format!("{:?}", backend.arch().map(|arch| arch.architecture())));
    out.push(format!("{:?}", backend.threads()));
    out.push(format!("{:?}", backend.read_memory(CODE, 4)));
    out.push(format!("{:?}", backend.write_memory(CODE, &[0, 0, 0x20, 0xD4])));
    out.push(format!("{:?}", backend.read_registers(THREAD).map(|regs| regs.pc)));
    out.push(format!("{:?}", backend.memory_regions().map(|regions| regions.len())));
    out.push(format!("{:?}", backend.resume(&ResumeRequest::continue_all())));
    out.push(format!("{:?}", backend.wait(Some(Duration::from_millis(50)))));
    out.push(format!("{:?}", backend.resume(&ResumeRequest::continue_all())));
    out.push(format!("{:?}", backend.wait(None)));
    out.push(format!("{:?}", backend.threads()));
    out
}

fn recorded() -> (Vec<String>, String)
{
    let buffer = Buffer::default();
    let mut recording = RecordingBackend::new(mock(), buffer.clone()).expect("recorder");
    let results = drive(&mut recording);
    drop(recording);
    let text = String::from_utf8(buffer.0.lock().expect("buffer").clone()).expect("utf-8");
    (results, text)
}

#[test]
fn replay_reproduces_every_recorded_result()
{
    let (live, trace) = recorded();
    let mut replay = ReplayBackend::from_reader(Cursor::new(trace)).expect("parse trace");
    let handle = replay.handle();
    assert_eq!(drive(&mut replay), live);
    assert_eq!(handle.remaining(), 0);
    assert_eq!(handle.finish(), Ok(()));
}

#[test]
fn trace_round_trips_through_jsonl()
{
    let (_, text) = recorded();
    let trace = Trace::from_reader(Cursor::new(text.clone())).expect("parse");
    assert_eq!(trace.to_jsonl().expect("serialize"), text);
}

#[test]
fn launch_matches_any_spec_and_wait_any_finite_timeout()
{
    let (live, trace) = recorded();
    let mut replay = ReplayBackend::from_reader(Cursor::new(trace)).expect("parse trace");
    drive_until_wait(&mut replay, &LaunchSpec::new("/elsewhere/prog").arg("--run-7"));
    assert_eq!(format!("{:?}", replay.wait(Some(Duration::from_secs(9)))), live[8]);
    assert_eq!(replay.handle().divergence(), None);
}

#[test]
fn thread_names_are_recorded_and_replayed()
{
    let buffer = Buffer::default();
    let mut recording = RecordingBackend::new(mock().with_thread_name(THREAD, "worker"), buffer.clone()).expect("recorder");
    recording.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    recording.threads().expect("threads");
    assert_eq!(recording.thread_name(THREAD), Ok(Some("worker".to_owned())));
    drop(recording);
    let text = String::from_utf8(buffer.0.lock().expect("buffer").clone()).expect("utf-8");
    assert!(text.contains(r#""method":"thread_name","thread":"#), "{text}");

    let mut replay = ReplayBackend::from_reader(Cursor::new(text)).expect("parse trace");
    replay.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    replay.threads().expect("threads");
    assert_eq!(replay.thread_name(THREAD), Ok(Some("worker".to_owned())));
    assert_eq!(replay.handle().finish(), Ok(()));
}

/// A trace recorded before `thread_name` existed has no such record: the call answers
/// `None`, takes no record, and the rest of the trace still replays.
#[test]
fn a_trace_without_thread_names_replays_them_as_none()
{
    let (live, trace) = recorded();
    assert!(!trace.contains("thread_name"), "{trace}");
    let mut replay = ReplayBackend::from_reader(Cursor::new(trace)).expect("parse trace");
    drive_until_wait(&mut replay, &LaunchSpec::new("/bin/prog"));
    assert_eq!(replay.thread_name(THREAD), Ok(None));
    assert_eq!(format!("{:?}", replay.wait(Some(Duration::from_millis(50)))), live[8]);
    assert_eq!(replay.thread_name(THREAD), Ok(None));
    replay.resume(&ResumeRequest::continue_all()).expect("resume");
    assert_eq!(format!("{:?}", replay.wait(None)), live[10]);
    assert_eq!(format!("{:?}", replay.threads()), live[11]);
    assert_eq!(replay.handle().finish(), Ok(()));
}

#[test]
fn pending_stops_are_recorded_and_replayed()
{
    let peer = ThreadId::new(THREAD.raw() + 1);
    let mock = MockBackend::new()
        .with_thread(THREAD, arm64_registers())
        .with_thread(peer, arm64_registers());
    let hit = |thread| StopEvent::Breakpoint {
        thread,
        pc: Address::new(0x1000),
    };
    mock.script_simultaneous([MockStop::new(hit(THREAD)), MockStop::new(hit(peer))]);
    let buffer = Buffer::default();
    let mut recording = RecordingBackend::new(mock, buffer.clone()).expect("recorder");
    recording.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    recording.resume(&ResumeRequest::continue_all()).expect("resume");
    assert_eq!(recording.wait(None), Ok(Some(hit(THREAD))));
    assert_eq!(recording.pending_stops(), Ok(vec![hit(peer)]));
    drop(recording);
    let text = String::from_utf8(buffer.0.lock().expect("buffer").clone()).expect("utf-8");
    assert!(text.contains(r#""method":"pending_stops""#), "{text}");

    let mut replay = ReplayBackend::from_reader(Cursor::new(text)).expect("parse trace");
    replay.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    replay.resume(&ResumeRequest::continue_all()).expect("resume");
    assert_eq!(replay.wait(None), Ok(Some(hit(THREAD))));
    assert_eq!(replay.pending_stops(), Ok(vec![hit(peer)]));
    assert_eq!(replay.handle().finish(), Ok(()));
}

/// A trace recorded before `pending_stops` existed has no such record: the call
/// answers no events and takes no record.
#[test]
fn a_trace_without_pending_stops_replays_none()
{
    let (live, trace) = recorded();
    assert!(!trace.contains("pending_stops"), "{trace}");
    let mut replay = ReplayBackend::from_reader(Cursor::new(trace)).expect("parse trace");
    drive_until_wait(&mut replay, &LaunchSpec::new("/bin/prog"));
    assert_eq!(format!("{:?}", replay.wait(Some(Duration::from_millis(50)))), live[8]);
    assert_eq!(replay.pending_stops(), Ok(Vec::new()));
    replay.resume(&ResumeRequest::continue_all()).expect("resume");
    assert_eq!(format!("{:?}", replay.wait(None)), live[10]);
    assert_eq!(replay.handle().divergence(), None);
}

/// The calls of [`drive`] before its first `wait`, launching `spec`.
fn drive_until_wait(backend: &mut dyn Backend, spec: &LaunchSpec)
{
    backend.launch(spec).expect("launch");
    backend.arch().expect("arch");
    backend.threads().expect("threads");
    backend.read_memory(CODE, 4).expect("read_memory");
    backend.write_memory(CODE, &[0, 0, 0x20, 0xD4]).expect("write_memory");
    backend.read_registers(THREAD).expect("read_registers");
    backend.memory_regions().expect("memory_regions");
    backend.resume(&ResumeRequest::continue_all()).expect("resume");
}

#[test]
fn a_call_the_trace_does_not_have_fails_clearly_and_stays_failed()
{
    let (_, trace) = recorded();
    let mut replay = ReplayBackend::from_reader(Cursor::new(trace)).expect("parse trace");
    let handle = replay.handle();
    replay.launch(&LaunchSpec::new("/bin/prog")).expect("launch replays");
    // The trace has `arch()` next; ask for memory at another address instead.
    let error = replay.read_memory(Address::new(0x2000), 8).expect_err("diverges");
    let BackendError::InvalidState(message) = &error else {
        panic!("divergence must be InvalidState, got {error:?}");
    };
    assert_eq!(
        message,
        "replay diverged at call #1: the engine called read_memory(0x2000, 8), but the trace has arch()"
    );
    // Every later call fails with the same divergence, even one that would match.
    assert_eq!(replay.arch().err(), Some(error.clone()));
    let divergence = handle.divergence().expect("divergence kept");
    assert_eq!(divergence.seq, 1);
    assert_eq!(divergence.expected, Some(CallSummary(BackendCall::Arch)));
    assert_eq!(handle.finish(), Err(ReplayError::Diverged(Box::new(divergence))));
}

#[test]
fn wrong_arguments_diverge()
{
    let (_, trace) = recorded();
    let mut replay = ReplayBackend::from_reader(Cursor::new(trace)).expect("parse trace");
    drive_until_wait(&mut replay, &LaunchSpec::new("/bin/prog"));
    let error = replay.wait(None).expect_err("recorded wait had a timeout");
    assert!(
        error
            .to_string()
            .contains("the engine called wait(None), but the trace has wait(Some(50ms))"),
        "{error}"
    );
}

#[test]
fn a_call_past_the_end_diverges_and_unmade_calls_fail_finish()
{
    let (_, trace) = recorded();
    let mut replay = ReplayBackend::from_reader(Cursor::new(trace.clone())).expect("parse trace");
    drive(&mut replay);
    let error = replay.kill().expect_err("trace has ended");
    assert!(
        error.to_string().ends_with("the engine called kill(), but the trace ended"),
        "{error}"
    );

    let mut short = ReplayBackend::from_reader(Cursor::new(trace)).expect("parse trace");
    short.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    let finished = short.handle().finish().expect_err("calls left");
    assert_eq!(
        finished.to_string(),
        "replay ended with 11 recorded call(s) never made; next is #1: arch()"
    );
}

#[test]
fn recorded_errors_replay_as_errors()
{
    let (live, trace) = recorded();
    // The last `threads()` ran after exit and failed; replay returns the same error.
    assert!(live[11].starts_with("Err(InvalidState"), "{}", live[11]);
    let mut replay = ReplayBackend::from_reader(Cursor::new(trace)).expect("parse trace");
    assert_eq!(drive(&mut replay)[11], live[11]);
}

#[test]
fn a_result_of_the_wrong_kind_diverges()
{
    let header = r#"{"type":"header","version":1,"architecture":"arm64"}"#;
    let call = r#"{"type":"call","seq":0,"call":{"method":"threads"},"result":{"status":"ok","value":{"kind":"unit"}}}"#;
    let mut replay = ReplayBackend::from_reader(Cursor::new(format!("{header}\n{call}\n"))).expect("parse");
    let error = replay.threads().expect_err("unit is not a thread list");
    assert!(
        error
            .to_string()
            .contains("the recorded result is unusable: expected a thread list result"),
        "{error}"
    );
}

#[test]
fn malformed_traces_are_rejected()
{
    let header = r#"{"type":"header","version":1,"architecture":"arm64"}"#;
    let call = |seq: u64| {
        format!(
            r#"{{"type":"call","seq":{seq},"call":{{"method":"kill"}},"result":{{"status":"ok","value":{{"kind":"unit"}}}}}}"#
        )
    };
    let parse = |text: String| Trace::from_reader(Cursor::new(text)).err();

    assert_eq!(
        parse(call(0)),
        Some(ReplayError::Header {
            line: 1,
            expected: "the trace header"
        })
    );
    assert_eq!(
        parse(String::new()),
        Some(ReplayError::Header {
            line: 1,
            expected: "the trace header"
        })
    );
    assert_eq!(
        parse(format!("{header}\n{header}\n")),
        Some(ReplayError::Header {
            line: 2,
            expected: "a call record, not a second header"
        })
    );
    assert_eq!(
        parse(r#"{"type":"header","version":99,"architecture":"arm64"}"#.to_owned()),
        Some(ReplayError::Version { found: 99 })
    );
    assert_eq!(
        parse(format!("{header}\n{}\n{}\n", call(0), call(2))),
        Some(ReplayError::Sequence {
            line: 3,
            expected: 1,
            found: 2
        })
    );
    assert!(matches!(
        parse(format!("{header}\nnot json\n")),
        Some(ReplayError::Parse { line: 2, .. })
    ));
    assert!(matches!(
        Trace::from_file("/nonexistent/ferros-trace.jsonl"),
        Err(ReplayError::Io(_))
    ));
}
