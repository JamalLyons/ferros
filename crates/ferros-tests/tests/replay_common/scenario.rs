//! The session calls a checked-in replay trace was recorded from, shared by the native
//! test that records it and the mock test that replays it.

use std::time::Duration;

use ferros_core::backend::StopEvent;
use ferros_core::{Address, BreakpointRequest, Session, SessionState};

/// How long a step of the scenario waits for its stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// A program's argument that names nothing machine-local, for the recorded launch.
pub(crate) const PROGRAM: &str = "ferros-fixture-hello";

/// What the scenario observed, compared between recording and replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Observed
{
    pub(crate) entry_pc: Address,
    pub(crate) breakpoint_stop: StopEvent,
    pub(crate) pc_at_breakpoint: Address,
    pub(crate) step_stop: StopEvent,
    pub(crate) exit: StopEvent,
}

/// On a launched `hello` fixture stopped at its first instruction: set a software
/// breakpoint two instructions ahead, run to it, step one instruction over its trap,
/// remove it, and run to exit. The address comes from the entry registers, so the
/// scenario needs no symbol table and replays with any object format.
pub(crate) fn break_step_exit(session: &mut Session) -> Observed
{
    let entry_pc = session.read_registers().expect("entry registers").pc;
    let target = Address::new(entry_pc.value() + 8);
    let id = session
        .add_breakpoint(BreakpointRequest::Software { address: target })
        .expect("add breakpoint");
    session.resume().expect("resume to breakpoint");
    let breakpoint_stop = session.wait(Some(STOP_TIMEOUT)).expect("wait").expect("breakpoint stop");
    let thread = breakpoint_stop.thread().expect("breakpoint stop names a thread");
    let pc_at_breakpoint = session.read_registers_for(thread).expect("registers at breakpoint").pc;
    session.step_instruction(thread).expect("step");
    let step_stop = session.wait(Some(STOP_TIMEOUT)).expect("wait").expect("step stop");
    session.remove_breakpoint(id).expect("remove breakpoint");
    session.resume().expect("resume to exit");
    let exit = session.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
    assert_eq!(session.state(), SessionState::Exited);
    Observed {
        entry_pc,
        breakpoint_stop,
        pc_at_breakpoint,
        step_stop,
        exit,
    }
}
