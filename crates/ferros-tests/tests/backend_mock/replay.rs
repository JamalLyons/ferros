//! Replays a backend trace recorded on macOS through a `Session` (issue #643).
//!
//! `traces/hello_break_step_exit.jsonl` was recorded by `tests/native/replay.rs` from a
//! real `hello` fixture: break two instructions past entry, step over the trap, remove the
//! breakpoint, run to exit. Here `ReplayBackend` answers every backend call from that
//! file, so the same scenario runs on any OS with no process, no fixture and no debugger
//! entitlement. Re-record it with `FERROS_BLESS=1 cargo nextest run -p ferros-tests
//! --test native replay::` on macOS.

use std::path::PathBuf;

use ferros_core::backend::StopEvent;
use ferros_core::backend::record::{ReplayBackend, ReplayError, ReplayHandle, Trace};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::{Address, BreakpointRequest, DebuggerError, LaunchSpec, Session, SessionState};

#[path = "../replay_common/scenario.rs"]
mod scenario;

fn trace_path() -> PathBuf
{
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("traces/hello_break_step_exit.jsonl")
}

/// A session driving the checked-in trace, launched (the trace's first call).
fn replayed() -> (Session, ReplayHandle)
{
    let replay = ReplayBackend::from_file(trace_path()).expect("load the checked-in trace");
    let handle = replay.handle();
    let mut session = Session::new(Box::new(replay), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new(scenario::PROGRAM)).expect("replayed launch");
    (session, handle)
}

#[test]
fn macos_trace_replays_break_step_exit_on_any_os()
{
    let (mut session, handle) = replayed();
    let observed = scenario::break_step_exit(&mut session);

    let StopEvent::Breakpoint { thread, pc } = observed.breakpoint_stop else {
        panic!("expected a breakpoint stop, got {:?}", observed.breakpoint_stop);
    };
    let target = Address::new(observed.entry_pc.value() + 8);
    assert_eq!(pc, target, "the trap reported at the breakpoint's address");
    assert_eq!(observed.pc_at_breakpoint, target);
    assert_eq!(observed.step_stop, StopEvent::SingleStep { thread });
    assert_eq!(observed.exit, StopEvent::Exited { code: 0 });
    assert_eq!(session.state(), SessionState::Exited);
    drop(session);
    handle.finish().expect("the scenario makes every recorded call");
}

#[test]
fn replay_fails_clearly_when_the_session_strays_from_the_trace()
{
    let (mut session, handle) = replayed();
    let entry_pc = session.read_registers().expect("entry registers").pc;
    // The recording set its breakpoint at entry + 8; this one reads other memory.
    let error = session
        .add_breakpoint(BreakpointRequest::Software {
            address: Address::new(entry_pc.value() + 12),
        })
        .expect_err("the trace has no read at entry + 12");
    let message = error.to_string();
    assert!(
        matches!(error, DebuggerError::Backend(_)),
        "divergence surfaces as a backend error: {error:?}"
    );
    assert!(
        message.contains(&format!(
            "replay diverged at call #4: the engine called read_memory({:#x}, 4), but the trace has read_memory({:#x}, 4)",
            entry_pc.value() + 12,
            entry_pc.value() + 8
        )),
        "{message}"
    );
    drop(session);
    let finished = handle.finish().expect_err("a diverged replay does not finish");
    assert!(
        matches!(finished, ReplayError::Diverged(ref divergence) if divergence.seq == 4),
        "{finished}"
    );
}

#[test]
fn replay_reports_recorded_calls_the_session_never_made()
{
    let (session, handle) = replayed();
    let trace = Trace::from_file(trace_path()).expect("load the checked-in trace");
    match handle.finish() {
        Err(ReplayError::Unconsumed { seq, remaining, next }) => {
            assert_eq!(seq, 2, "only the launch (`launch`, `threads`) was replayed");
            assert_eq!(remaining, trace.records.len() - 2);
            assert!(next.to_string().starts_with("read_registers(thread "), "{next}");
        }
        other => panic!("expected unmade calls to fail finish, got {other:?}"),
    }
    // A session dropped early kills its process: a call the trace has not reached.
    drop(session);
    let finished = handle.finish().expect_err("drop diverges");
    assert!(
        finished
            .to_string()
            .contains("replay diverged at call #2: the engine called kill(), but the trace has read_registers(thread "),
        "{finished}"
    );
}
