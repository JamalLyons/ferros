//! Records the scenario `tests/portable/backend_mock/replay.rs` replays (issue #643), and replays
//! the fresh recording against the same scenario.
//!
//! With `FERROS_BLESS=1`, the recording replaces the checked-in trace,
//! `crates/ferros-tests/traces/hello_break_step_exit.jsonl`, with its launch spec reduced to
//! the program's file name so the trace names no machine-local path.
#![cfg(target_os = "macos")]

use std::io::Cursor;
use std::sync::{Arc, Mutex};

use ferros_core::backend::LaunchSpec;
use ferros_core::backend::record::{BackendCall, RecordingBackend, ReplayBackend, Trace, TraceLaunchSpec};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::{Session, SessionState};
use ferros_macos::{MacOSBackend, MacOSRuntime};
use ferros_tests::{fixture, golden, harness};

#[path = "../replay_common/scenario.rs"]
mod scenario;

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Buffer
{
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize>
    {
        self.0.lock().expect("buffer").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()>
    {
        Ok(())
    }
}

#[test]
fn recorded_break_step_exit_replays_without_a_process()
{
    harness::run(|t| {
        let fixture = fixture!("hello");
        let tag = t.tag();
        let buffer = Buffer::default();
        let recording = RecordingBackend::new(MacOSBackend::new().expect("backend"), buffer.clone()).expect("recorder");
        let mut session = Session::new(Box::new(recording), MockObjectFormat::shared()).with_runtime(MacOSRuntime::shared());
        let spec = LaunchSpec::new(fixture.path())
            .arg(tag.as_str())
            .stdout(ferros_core::backend::StdioSpec::Null)
            .stderr(ferros_core::backend::StdioSpec::Null);
        session.launch(&spec).expect("launch hello");
        let live = scenario::break_step_exit(&mut session);
        drop(session);

        let raw = String::from_utf8(buffer.0.lock().expect("buffer").clone()).expect("utf-8 trace");
        let mut trace = Trace::from_reader(Cursor::new(raw)).expect("parse fresh trace");
        let BackendCall::Launch { spec } = &mut trace.records[0].call else {
            panic!("the trace starts with {:?}", trace.records[0].call);
        };
        *spec = TraceLaunchSpec::from(&LaunchSpec::new(scenario::PROGRAM));

        // The fresh trace replays with no process and no Mach-O parsing.
        let replay = ReplayBackend::new(trace.clone());
        let handle = replay.handle();
        let mut session = Session::new(Box::new(replay), MockObjectFormat::shared());
        session.launch(&LaunchSpec::new(scenario::PROGRAM)).expect("replayed launch");
        assert_eq!(scenario::break_step_exit(&mut session), live);
        assert_eq!(session.state(), SessionState::Exited);
        drop(session);
        handle.finish().expect("replay follows the whole recording");

        if golden::is_bless() {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("traces/hello_break_step_exit.jsonl");
            std::fs::write(&path, trace.to_jsonl().expect("serialize trace")).expect("write trace");
        }
    });
}
